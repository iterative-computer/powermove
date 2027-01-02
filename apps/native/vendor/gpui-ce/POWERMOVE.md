# Powermove GPUI-CE fork

Upstream: https://github.com/gpui-ce/gpui-ce
Pinned commit: `bc577476a0eb55173ef985585cfb487f75ab1cab`.
License: Apache-2.0, retained in LICENSE.md and crate license/notice files.
Shallow-cloned with `git clone --depth 1`, then removed the nested .git.
Omitted root assets, examples, benches, tooling, CI and upstream lockfile.
The macOS Metal dependency closure is retained (14 crates), and for Linux
gpui_linux and gpui_wgpu from the same commit (see "Linux" below). Other
platforms, fonts/example packages, benches and their dev-dependency edges are omitted.
The upstream Rust-authored shaders are retained, rather than replacing their pipeline.

Powermove modifications are described below as they are introduced. Upstream source
notices are preserved. No patch has been submitted upstream yet.

References inspected: Frame's excluded vendor workspace/path overrides
(https://github.com/66HEX/frame/blob/master/Cargo.toml), and
https://github.com/luciascarlet/gpui-glass-demo. The latter uses custom WGPU glass;
we use AppKit materials per the native composition contract, with no shader code copied.

Pruned unused crates: gpui_ce_fonts, gpui_elements, gpui_path, gpui_platform, gpui_tokio, gpui_web, gpui_windows, gpui_zed_util.

## Powermove patches (S2)

Each modified source carries a Powermove notice. The native workspace uses direct
path dependencies and its own lockfile/toolchain. These are additive Metal APIs,
not WGPU emulation. All upstream intent below is proposed, not submitted.

| Patch | What and why | Status / upstream intent |
|---|---|---|
| P-REENTRY | Track the caller through `Entity::read` and `EntityMap::read` so a reentrant read reports the offending call site in panic telemetry. | Implemented. Propose upstream for diagnostics. |
| P-DEVICE | `MacPlatform::new_with_metal_device`, `MetalRenderer::new_with_device` and `new_headless_with_device` retain the app's device. Otherwise preserve upstream enumeration. Atlas, queue and window layer use that same device. Reject imported texture/event device mismatches. | Implemented, builds and headless imports pass. Propose explicit device injection rather than global device state. |
| P-HEADLESS | Expose existing Metal capture/render APIs and `PlatformHeadlessRenderer` in ordinary builds. Autorelease pools bound capture/submission temporaries; unified-memory captures use Shared storage (Managed on discrete GPUs). | Implemented, real GPU captures pass without an unlocked desktop. Full GPUI test app context remains test-gated; AppKit/WebKit cannot be captured by this renderer. Propose production capture feature/API independent of test-support. |
| P-TEXTURE | `NativeTexture` + `Window::paint_texture`; BGRA8Unorm/RGBA16Float, premultiplied SDR sRGB, top-down. Use upstream surface shader's RGB branch and premultiplied ONE / ONE_MINUS_SRC_ALPHA pipeline. Encode MTLEvent waits before render encoders. Deduplicate source fences, retain textures/events/pool leases per submission, notify after completion (including failure). Cached scenes keep their own leases. | Implemented; pixel, delayed signal, repeat-submission, clip and retirement tests pass. Propose typed native texture source with completion lease. No CPU pixel upload/readback in consumption; test producer/readback only in verify. |
| P-LAYER | Main-thread RAII registration invokes a host immediately before GPUI draw/present. Explicit CATransaction and transactional drawable present enclose slot frame changes. Spike hosts a below CAMetalLayer, masked WKWebView, above native field and native glass transport. | Prototype; actual resize/display behavior unverified. Propose frame-scoped composition publication hook, replacing a process-global native overlay. |
| P-HIT | GPUIView hitTest converts AppKit coordinates into top-left points and declines transparent regions. Above siblings and child windows win through AppKit. Host's native SlotView applies matching shape mask/hit clip. | Prototype; deterministic ordering/capture/clip tests pass, AppKit drag tests unverified. Propose host-provided frame hit/occlusion data with ordinary GPUI behavior when unregistered. |
| P-TEXT-SCROLL | Embedded multiline fields pass wheel events to the enclosing panel when their text fits or reaches an edge. | Local AppKit integration. |
| P-TEXT-ENTRY | `gpui::text_entry` holds what a host and its text fields share (`TextKind`, `TextEvent`, `NumberReader`), so that Linux's drawn fields and AppKit's answer alike; `gpui_macos::native_text` re-exports them. | Implemented. |
| P-TEXT | Actual NSTextField native slot and a menu search field; AppKit owns responder and composition. | Partial; no full text slot API, multiline field, inFields key resolver, IME/Services test. Upstream intent: native-input ownership integrated with composition slots. |
| P-A11Y | `composition::publish_accessibility` supplies the committed reading order. `composition::expose` adds a view its host places itself, in a window with no registered composition (the Export sheet's form). Ivar-free wrappers on AccessKit's content view and root merge its GPUI nodes with unignored native slot elements, preserving both parent chains. GPUIView forwards AX hit testing; window/panel focus forwards to the content adapter; GPUI focus reclaims the native first responder. | Implemented in S2b. External AX order, parents, frames, WebKit inner field, focus transitions, hit tests and native actions pass with the session locked. Windowless NSTextField/NSTextView/NSButton reorder, removal and teardown probes pass. Spoken VoiceOver traversal remains unverified. Upstream intent: an adapter-supported foreign-child/graft API; this pin has no such API, so the documented AppKit fallback is isolated in the macOS backend. Not submitted upstream. |
| P-A11Y-PRESS | `Div`: a node with click handlers answers an assistive Press (AccessKit `Click`) by calling those handlers with a keyboard `ClickEvent`, as Return does. Upstream's fallback clicked the pointer at the node's centre, which a child with its own handler took (a timeline row's name label swallowed the row's selection). | Implemented; on-screen proof with cua-driver on a timeline row. Upstream intent: the documented on_click → AX Click handler. |
| P-A11Y-SYNTHETIC | `A11ySubtreeBuilder::push_child_at` gives a synthetic child its window bounds: the accessibility frame and the entry the built-in `Click` uses, so an assistive Press clicks its centre as it does an element's. The timeline's clips are synthetic children of the tracks list. | Implemented; headless press test in `app/src/timeline_tests.rs`. Upstream intent: bounds for synthetic children. |
| P-A11Y-CACHE | A cached view (or deferred draw) whose prepaint is reused replays last frame's accessibility nodes under its parent (the frame's node log records each node's depth; the prepaint range records where its nodes start), with their bounds, focus registrations, focus and action listeners, instead of rendering again. The first frame after (re)activation renders every view. Updates to the adapter carry only nodes that changed (none when nothing did); the whole tree is kept for replay and `a11y_tree()`. | Implemented; headless test `crates/shell/tests/a11y_cache.rs` (reuse, focus, press, incremental updates applied give the whole tree). Upstream intent: replay a11y nodes with reused prepaint; incremental tree updates. |
| P-FEEL | Opt-in input-to-photon probe (`PM_FEEL_TRACE=<file>`, `gpui_apple::feel`): AppKit mouse/scroll/key events and app-dispatched input note their timestamp; the next drawable carries the oldest one and its presented handler appends `{ui, path, input, frame, draw, target, presented}` (host seconds). Off without the variable: no handler, file or clock reads. On, a writer thread opens and appends the file (main never touches it; a full queue drops lines). | Implemented; measured by `crates/app/tools/feel.py`. Diagnostic only, not proposed upstream. |
| P-FEEL-OBSERVE | `gpui_apple::feel::observe(frame, input)`: the app (product telemetry) gets each frame's build time (from its start until it is encoded, before any drawable wait, ms) and drag/scroll input kinds, on the main thread. Unset: one atomic load a frame. | Implemented for `pm-telemetry` frame summaries. Not proposed upstream. |
| P-SHEET | `WindowOptions::parent` names the window a `WindowKind::Dialog` attaches to as a sheet (resolved to its `NSWindow` through the parent's window handle); without it, the main window as before. A background app has no main window, and with several projects open the main one isn't always the one that asked. | Implemented; on-screen proof: the Export sheet attaches to its editor window in a background launch. Upstream intent: explicit sheet parent. |
| P-CHILD | Every way a window is shown (GPUI's open, activate and set_visible, tab joins, the app's own raises) goes through `child_window::present`. Child windows (pop-ups, floating windows, the palette, the field menu, the colour panel; marked by hiding on deactivation) sit at the normal level as a child of the window that asked (`WindowOptions::parent`, else the main window), never on every Space, and show only while the app is active: asked for while it's inactive, one waits and shows on activation, unless it or its parent closed or hid meanwhile. Other windows come forward only while the app is active and otherwise appear behind other apps. Attaching resets a child's hiding and Spaces, so `attach` reapplies the policy. | Implemented; headless tests `crates/shell/tests/child_windows.rs` (AppKit window properties, attach and reparent, the inactive-app queue, no direct ordering in the creation sources) and `child_windows_gpui.rs` (GPUI's real open and activate paths with activation prohibited: a PopUp stays off screen, attached, and never shows after its parent closed). Upstream intent: windows owned by their window; nothing from an inactive app over other apps. |
| P-SHEET-WAIT | Every sheet goes through `child_window::sheet(parent, sheet, begin, cancel)`. A normal launch (and every release build) begins it at once, exactly as AppKit does. A development LANE launch only (opt-in set in process by the development `--draw-occluded` flag the lane launcher passes; never by the environment; compiled out of release builds) holds a sheet asked for while the app is inactive, because `beginSheet` orders its parent front and let macOS activate a lane app over the owner's work: it waits attached to nothing and begins on activation or when its minimised window is restored; an entry that never begins runs its `cancel` (forgotten by its owner — `OpenSheet::close`, an extension page closing its modal, `close_sheets` — or its window torn down, by sheet or by parent), so nothing waits forever; in that mode an alert (a question) answers itself with its Escape choice instead of waiting, so a lane quit never waits on a hidden question. With `--open` as well, a held sheet stands just above its window for review captures. | Implemented; headless tests `crates/shell/tests/child_windows.rs` (normal launch begins at once; lane: waits, cancelled when forgotten, when its parent is torn down, when its window closed before activation, begins on activation; restore observer; a scan that every sheet site goes through the gate) and `child_windows_gpui.rs` (a Dialog begins at once in a normal launch; in a lane a Dialog and a prompt wait and are cancelled once their window closed); `main.rs` `only_the_lane_flag_holds_sheets_and_only_with_open_stands_them`. Upstream intent: none (development tooling). |
| P-120 | On macOS 14+ the view's own `CADisplayLink` paces the Metal renderer, which asks the layer for its drawable (PM-310: on a 120 Hz display a `CAMetalDisplayLink` drawable reaches the glass 41.6 ms after its update, five refreshes, whatever its frame latency or the layer's drawable count; the view's link and its own drawable take two to three). `PM_GPUI_METAL_DISPLAY_LINK=1` restores the `CAMetalDisplayLink`, which supplies one retained drawable per callback: reserve half a refresh before its submission deadline; reject stale updates without draining GPUI demand. Two-frame GPU render-ahead; commit then call `present()` before the CPU deadline, without `nextDrawable` or `waitUntilScheduled` on stable frames. Geometry changes, first publication, untracked hosts and AppKit synchronous paints remain transactional. Release unused callback drawables; invalidate the link on window teardown. The older CVDisplayLink fallback retains continuous-frame coupling. `PM_GPUI_CV_DISPLAY_LINK=1` selects the CVDisplayLink, to measure it. The layer has two drawables and display sync off (PM-310: presenting every refresh with display sync queues about four frames, 34 ms from draw to glass on a bare layer against 17 ms without; Powermove scrolls at 27-29 ms input to screen instead of 35-42, as evenly paced, and playback keeps 24 fps without tearing); frames stay driven by the display link alone (drawing on input as well paced unevenly). `PM_GPUI_DISPLAY_SYNC=1` restores display sync, `PM_GPUI_DRAWABLES=3` the third drawable. Native AppKit tab-bar accessories are no longer hidden/collapsed. | CPU headroom and drawable-wait improvement measured; **zero-miss display gate still FAIL**. Upstream intent: compositor-paced frame source with callback-owned drawable and geometry-scoped transactions. |
| P-LAUNCH | `MacPlatform::run` calls `finishLaunching`, applies the default Regular policy and runs the app's launch callback before `NSApplication::run`, instead of waiting for LaunchServices' open-application Apple Event (15-25 ms idle at every launch); `run` skips `finishLaunching`, and `applicationDidFinishLaunching:` still installs the observers and finds no callback left. That early work runs in its own autorelease pool, drained before `run`: without it a window the callback opened was never freed after closing. Documents and links arrive after the callback through `open_urls` (the shell buffers them on a channel either way). Adapted from NativeGPUI (github.com/Cafekery/NativeGPUI @63a384c) patches 0003 (finish launching immediately) and 0007 (launch callback pool), Apache-2.0. NativeGPUI 0005 (keep the first window hidden, then order it and draw its first frame in one transaction) was ported, measured and dropped: our first window opens after the library attaches, outside the callback, and deferring it ordered the window ~225 ms later with its content no sooner (PM-609). | Implemented; `crates/shell/tests/launch_release.rs` (a window opened in the callback is freed after closing; fails without the pool). Measured in PM-609: the callback 11-17 ms earlier, the window ordered 4-25 ms earlier (medians of three interleaved series of ten). Upstream intent: as NativeGPUI. |
| P-LAUNCH-TRACE | Opt-in launch timing (`PM_LAUNCH_TRACE=<file>`, `gpui_apple::launch`): NDJSON lines `{m, w}` (Unix ms) for the process start (`exec`, from `proc_pidinfo`), `run`, `will_finish`, `did_finish`, `callback_end`, each window's `order`, and app marks (`main`, `engine`, Home's `recent`, a project's `opened` and its viewer `picture`); each window's first drawable and the drawable after an app mark write a `present` line from its presented handler (presentedTime as wall time; `exact:false` when the drawable never reached the glass); `idle` is the main run loop's first wait for events after a traced present. Off, each costs one cached flag read. | Diagnostics only; measured with the lane tools in PM-609. Idea from NativeGPUI's `launch_trace` (Apache-2.0). |
| P-DRAW-TRACE | Opt-in frame diagnostics. `PM_DRAW_TRACE=1` prints one `PM_DRAW {json}` line per drawn frame on stderr: the dirty view count, the views rendered, each view type's own (exclusive) layout/prepaint/paint time, and the frame's layout, prepaint, paint and a11y phases; `PM_FRAME` lines time next-frame callbacks. `PM_GPUI_FRAME_LATENCY` (1.0-2.0) and `PM_GPUI_DRAWABLES` (2-3) override P-120's frame latency and the layer's drawable count (two by default) to measure input-to-glass. Off, each costs one cached flag read. | Diagnostics only; defaults unchanged. |
| P-DRAWABLE-STALL | When GPU work and the current picture can occupy all drawables, the window retries on the next refresh before preparing a frame. Supplied drawables and AppKit synchronous paints still proceed. Scene sizing and Metal buffer allocation run outside the pool lock shared with completion callbacks. | Implemented. Unit test `drawable_budget_reserves_the_onscreen_picture`. |
| P-NEVER-WAITS | `gpui_macos::composition::NeverWaits`: while a host holds one for a view, its window takes drawables through the direct pace (`DrawableSource`, off the main thread) whatever it moves, and a frame with none in hand is drawn on the next update. For a host that orders a window over this one (the panel drag's stage): the window server keeps back what the window presents until AppKit's transaction with that order commits, and a main thread waiting in `nextDrawable` cannot commit it, so both stood still for the layer's one second timeout. A third drawable only made that rarer. | Implemented for the panel drag. Checked on screen over cold starts under load (`PM_GPUI_PRESENT_TRACE=1`): no frame waits. |
| P-SCROLL-LAYER | A scrolling div that declares its content independent of the offset (`.scroll_layer()`) records what its children drew, one size past its edges along the axes it scrolls, with their hitboxes (`gpui::scroll_layer`). A wheel step inside that recording moves the offset and asks for a frame without notifying the view: the cached view's frame is reused and the layer replayed from its recording, shifted and clipped to the div again (`Scene::replay_layers`, `Window::reuse_hitboxes`). `.scroll_layer_reach(n)` records `n` sizes past each edge: for a list whose rows are all built (Properties while it is scrolled), so no step of a longer scroll draws it again. A step past the recording, a text input, deferred draw or transformed glyph inside notifies as before; 150 ms after the last step the view draws in full; hover follows the replayed steps (PM-710 on screen). Cached views inside a recording draw in full. A layer recorded inside another's recording draws its view again on its steps (the outer replays it as recorded). AppKit slots follow through P-SLOT-REGION. `PM_SCROLL_LAYER=0` turns it and P-TRUNCATE-CACHE off (measurement); `PM_DRAW_TRACE` names refused steps. | Implemented (PM-311). |
| P-SCROLL-LAYER-EDGES | A scroll layer whose div fades at the edges it can still scroll past (`scroll_edge_fade_y`) keeps the masks its clip is made from (`scroll_layer::EdgeFades`): a step that reaches or leaves an edge moves the fades in the replayed clip and in its slot region instead of drawing the view again. A layer with nothing to scroll (content no larger than its div) records nothing, so a layer inside it stays a layer of its own rather than a nested one that draws its view on every step; a driven layer is kept whatever its extent (its owner steps it). A replayed step moves every recorded clip with its content, rounded shapes included, by exactly the device pixels a plain draw at that offset moves it (each snaps the whole element offset, recorded as the layer's `base`, so fractional steps replay identically), clips its content to the device-pixel cover a plain draw uses, and picks each primitive's rounded shape as a plain draw does (its own mask within the viewport's). | Implemented (PM-710); `crates/shell/tests/slot_region.rs`: `a_scroll_layer_moves_its_edge_fades_without_drawing_again`, `a_scroll_layer_inside_a_body_that_fits_replays_its_steps`, `a_replayed_step_moves_rounded_clips_with_the_content` (whole, -0.3 pt at 2x, half outside a rounded viewport; against a plain draw), `a_driven_layer_with_nothing_to_scroll_still_replays_its_owners_steps` (each fails before). |
| P-FLAT-OPACITY | An opacity group whose primitives do not cover one another is drawn in place: `Scene::finish` multiplies the group's opacity into its sorted primitives and the render plan passes over its markers, instead of three passes over the whole window (clear and store the group, composite it, load its parent again). A group at zero opacity (controls shown on hover) is not drawn at all. Kept isolated: filters, overlapping primitives, a quad with both background and border, video and backdrop filters, a group holding an isolated one, rounded or faded clips, contents reaching past the group's clip, more than 64 primitives. The recorded paint operations keep the group, so replays and cached views are unchanged. `PM_FLAT_OPACITY=0` isolates every group again (measurement). | Implemented. Found scrolling the timeline: twelve invisible hover buttons isolated per frame at 2880x1800, best-case window GPU time 15 ms, 2.6 ms without. Tests in `gpui/src/scene.rs`; pixel comparison `an_opacity_group_drawn_in_place_matches_its_isolated_pixels` in `gpui_apple`. Upstream intent: generic. |
| P-PACKED-PATHS | `MetalRenderer` shelf-packs all path batches in a scene into one compact MSAA atlas (with 1 px transparent gutters and exact integer device-pixel shifts) and rasterizes them in a single pre-pass before the main render pass begins. Each `PrimitiveBatch::Paths` then composites inline via `PathSprite`'s `texture_offset`/`texture_size` without breaking the main render pass, avoiding full-window MSAA clears/resolves and 21 MB main-target store/load round-trips per batch. Batches that exceed atlas bounds fall back to the full-window intermediate pass. `PM_PACKED_PATHS=0` restores per-batch full-window passes (measurement). | Implemented. On a 2880x1800 3-batch timeline scene (54 paths), real M1 Max GPU time dropped 1.57 ms → 1.10 ms (-30%) and CPU encode 0.107 ms → 0.074 ms (-31%), eliminating 6 full-window passes and the 21 MB full-window path intermediate. Pixel comparison `packed_paths_prepass_matches_full_window_pixels` in `gpui_apple`. Upstream intent: generic. |
| P-LAZY-TABSTOPS | `TabStopMap` records `TabStopOperation` history during paint and `replay` (`extend_from_slice`) and builds its `by_id` hash map and `SumTree` lazily on first Tab navigation (`next`/`prev`), retaining the `insertion_history` allocation across frames. `tab_stop_count` counts unique stop ids without building the `SumTree`. Previously every frame rebuilt the `SumTree` for every focus handle in every cached panel. | Implemented. In unoptimized test builds, cut `ui_latency_catalogue` timeline scroll retired instructions by ~48% (`W6m` 281M → 146M, 15.7 ms → 9.5 ms; hitches 48 → 4). Unit test `lazy_index_invalidates_on_replay_and_insert_and_counts_unique_stops` in `gpui/src/tab_stop.rs`. Upstream intent: generic. |
| P-LIVE-FILL | `Window::paint_live_quad(quad, fill)` paints a quad whose fill is asked for each time it reaches a scene: when painted, and whenever the cached view or scroll layer holding it is replayed. `Window::refresh_live_fills` asks for a frame that draws no view, so a value that changes only a fill (a hover wash fading) costs a replay instead of the view's render, layout and paint. A quad with no fill keeps its place in the order and draws nothing. | Implemented; `crates/shell/tests/live_fill.rs`. Upstream intent: generic. |
| P-ERASE-QUAD | `Window::erase_quad(bounds, corner_radii, corner_smoothing)` clears what the frame has drawn under it, colour and opacity, so a layer beneath the window's content (the composition picture inside a custom interface) shows through whatever backgrounds were painted there. It is an ordinary quad flagged in its padding word, in a batch of its own, drawn by the quad shaders with destination-out blending. | Implemented; `an_erasing_quad_clears_only_what_is_under_it` in `gpui_apple`, `an_erasing_quad_is_a_batch_of_its_own` in `gpui/src/scene.rs`. Upstream intent: generic. |
| P-FADED-BORDER | `paint_quad` draws a border without a background whole where the clip fades. As strips, each faded towards its own end: the line along the top of a card in a scrolled page was nearly gone. | Implemented; `a_border_fades_where_its_clip_ends` in `gpui/src/elements/div.rs`. Propose upstream. |
| P-GLASS-IN-CORNERS | `paint_backdrop_filter` cuts a blur to the rounded clip it lies in where one of its corners crosses the clip's: a glass bar at the foot of a window that rounds itself (Linux) filled the window's corners with a square. A backdrop is cut to one rounded shape, so the clip's stands in its place and the element's own bounds become its mask; both renderers blur no more of it than that mask (`blurred_bounds`). Glass that lies inside the corners keeps its own. | Implemented; `a_backdrop_is_cut_to_the_corners_it_crosses` in `gpui/src/window.rs`. Propose upstream. |
| P-FAST-REPLAY | `Scene::replay_layers` replays unchanged cached views (outside active layers/filter groups and with no shifted scroll layers) in one linear pass that shifts their precomputed relative draw orders and inserts a single summary bounding box into `BoundsTree` (plus an order floor when filter boundaries are present), avoiding per-primitive R-tree searches/splits for every glyph and quad of untouched docked panels. `ScrollLayer` tracks last-replayed offset/scale so unmoved layers reuse `prev_scene`'s already-clipped ops, and moved layers stream shifted ops without an intermediate `Vec` while culling off-screen primitives before cloning. | Implemented. In unoptimized test builds, cut `ui_latency_catalogue` timeline scroll further (`W6w` 281M → 208M, 19.0 → 13.6 ms; `W6m` 146M → 123M, 9.5 → 8.0 ms; `W7w` p95 147M → 124M, 0 hitches). Unit test `fast_replay_preserves_order_and_filter_isolation` in `gpui/src/scene.rs`. Upstream intent: generic. |
| P-ASKED | A press, a focus move, a switch between keys and pointer, and each move of a drag draw again only the views they can change (`gpui::asked`). Upstream refreshes the window for each, which drew every cached view: twice for one click, and on every step of a drag. A view records what its drawing asks the window (whether a handle is focused, which element is, the kind of the last input under the pointer, what is dragged over it); a change marks the views that asked, and a focus move also the views around the old and the new focus. A press, a release and a tooltip mark the view they belong to. An element also records the hover it was drawn with, so one that came up under a still pointer loses it when the pointer leaves (the refresh on a press used to hide that). `Window::refresh` still draws everything, and a drag's start and end still call it. | Implemented; `crates/shell/tests/asked_views.rs`, and the app's `ui_full_draw_tests` compares every step of the workspace with a full draw. Upstream intent: none. |
| P-MOVED-VIEW | A cached view its parent moves up and down (`ViewElement::moves`: a panel in a dock's scrolling column) records what it draws as a layer of its own, up to one clip height above and below its clip and no further than the view says its rows are built. Where only its place or its clip changed since the last frame and the recording covers what shows there, the frame replays it shifted under the clip now (`Window::move_view_layer`), with its hitboxes and the slot region of its scroller, instead of drawing it; 150 ms after the last move it draws in full. A view holding a scroll layer of its own keeps that one instead (`ViewElementState::layered`): moved, it draws again. `moves` answers `None` on a drawing whose inner scroller starts recording (Properties' list, as a wheel scroll of it begins): recorded inside the view's own layer it could not be replayed. Before, every wheel step over a column drew every panel in it. | Implemented; `crates/shell/tests/moved_view.rs` compares every step with a view drawn there. |
| P-ID-PATH | `GlobalElementId` is an element's own id and its parent's global id, with the hash of the path taken once, and the window keeps the id being drawn instead of a stack of ids. Upstream copies the whole path for each element and hashes all of it at every look-up of the element's state (up to six a frame for each element), about a sixth of a drawing's time in deep panels. Two ids are equal when their paths are, as before; the accessibility node id is that hash. | Implemented; every suite that keeps element state across frames. Upstream intent: offer. |
| P-HIDDEN-SLOTS | Hidden AppKit slots in a scroll region (unfocused dense `NativeTextSlot` fields at rest, e.g. timeline property rows, and off-screen `NativeControlSlot` controls outside their clip) do not wake or materialize their `slot_region` container, do not reparent, and return `false` from `pending()` / `moved` when already unseen. Scrolling a region whose slots are all hidden (like an expanded timeline at rest) therefore skips the transactional `CATransaction` + `waitUntilScheduled` present path while keeping visible controls and active editors locked to their rows. | Implemented in `gpui_macos/src/{native_text.rs, native_control.rs}`. Headless AppKit test `hidden_in_region_no_transaction` in `crates/shell/tests/hosted_present.rs`. Upstream intent: none (Powermove slot API). |
| P-SLOT-REGION | Every scrolling div is a region for the AppKit slots painted inside it (`gpui::slot_region`, `gpui_macos::slot_region`): a slot stages its bounds in the region's content coordinates, and the platform keeps one clipping container per region (the clip view carries the edge fades; nested regions nest) whose content view moves by the region's offset. A wheel step changes one view's origin whatever the number of slots, in the slot transaction of the frame that draws the scrolled content: a replayed scroll layer at the offset it replays, a repainted scroller at the one it painted. A slot whose placement and container are unchanged touches no AppKit view. Clip edges at or past the region's are the container's; a nested region's container also keeps the clips of views between it and its parent region. A region is published only while a frame draws it (painted, or in a reused view's paint, replays included). A slot its region's view shows none of is hidden (no keys, not read out), and joins the window only once shown (P-SLOT-LAZY). Views move between parents by being added to the new one; one holding the first responder stays put (at the same place on screen) until the edit ends. The window prepares its Metal frame (drawable, encoded commands) before publishing slots: a frame that cannot present moves nothing and keeps its staging; a frame that would move slots waits for the next update while an earlier asynchronous present is still in flight. Only a CAMetalDisplayLink's drawable is presented right after its commit; any other is presented by its command buffer. Only a frame that moves a hosted view presents with the transaction (and waits for its command buffer's scheduling), then flushes it so its drawable goes back to the layer at once (NativeGPUI 0002); the frames between, a direct window's included, present at once. Replaces the slot pictures drawn in GPUI while a body scrolled. | Implemented (PM-696); `crates/shell/tests/slot_region.rs` (slot on its drawn row after every step: layer, nested layers, cached view, plain scroller, paused and playing), `hosted_present.rs` `regions` (containers, nesting, per-step cost by slot count). |
| P-FRAME-DRAWS | A real (production) app draws a window only when its platform asks for a frame. The app links `headless-support` (MCP captures, the effect lab), which also enabled the test harness's draw of every dirty window as effects settle: each notify drew the tree outside the frame callback without presenting it (five to seven draws per frame shown while a panel scrolled during playback). Test and headless apps still draw as effects settle. | Implemented (PM-696). |
| P-HOT-STATE | With `hot-patching` on macOS (`tools/dev-ui`, debug builds only), `gpui::hot_patch` takes the development server's patches in place of `dioxus_devtools::connect_subsecond`. A patch dylib has its own copy of the statics and thread-locals of every crate it recompiled, back at their initial values, and the app crashed on the first one (an Objective-C class's ivar offsets read as zero). The running values are carried over first: thread-locals share their storage, and statics are the app's own, which `tools/dev-ui-bin/cc` links the patch to. A static that is new or whose type grew is copied. `gpui::hot_patches()` counts the patches, for views that cache what they drew. | Implemented. The state handoff belongs in subsecond. |
| P-BENCH-FRAMES | Tests and headless runs only. `App::set_draws_on_frames` turns off drawing at every effect flush, `Window::simulate_display_frame` delivers one display frame as a real window's does, and `gpui::watch_background` brackets background work run on the test thread, so a bench counts what each display frame costs the main thread. `Window::next_frame_askers` says where the next frame was asked for. | Implemented. |
| P-TRUNCATE-CACHE | A truncated label is shaped once per text, runs, size, widths and affix (a per-window cache, cleared past 8192 entries); layout measured each truncated label several times a frame. | Implemented (PM-311). |
| P-TRANSITION-REST | A `Transition` at rest is sampled through a read (`Animated::resting_sample`), not a mutable borrow: dropping the borrow notified the state, so every view that evaluated a resting fade or slide drew again the next frame (the workspace's 18 panel-corner fades redrew the whole window on every scroll step). A running transition samples as before. | Implemented (PM-702); `v4_view_tests::a_transition_at_rest_evaluates_without_notifying`. |
| P-SLOT-LAZY | A `NativeControlSlot` joins the window the first time a present shows it, not when it is made. AppKit lays out every view in the window, hidden or not, and on macOS 27 a control's first layout builds its SwiftUI graph: Settings › Shortcuts (369 buttons, about twenty on screen) stalled the main thread about half a second on every visit. | Implemented; `crates/shell/tests/hosted_present.rs` checks a slot is not in the window until a present shows it. Upstream intent: none (Powermove slot API). |
| P-NO-HIERARCHY-IN-DISPLAY | No hosted view joins, moves between or leaves a window's views inside AppKit's layer display pass (`displayLayer:`, inside `CA::Transaction::commit`: a window's first paint, a live resize). Every such change goes through `gpui_macos::hierarchy::{add, remove}`: outside a pass it acts at once; inside one it waits for the main queue's next turn, right after the commit, with frame, hidden state and alpha already set by the present (a view leaving hides at once). On macOS 27.2 a text field added inside the pass asserts in AppKit (`NSDP_getComputedPropertyValue`): the sign-in sheet, a new window whose first frame is AppKit's, aborted on every open (GitHub #272). | Implemented; `crates/shell/tests/hosted_present.rs` `display_pass` (a content view that fails on any subview added or removed inside a pass; control, text slot and drop inside a pass). |
| P-SLOT-BLEED | A `NativeControlSlot`'s clipping wrapper reaches 8 pt past its control on every side (still cut by the slot's clip and its region's container), and a press in that margin passes to GPUI's view. A Liquid Glass control draws its rim and shadow outside its frame: a wrapper cut at the frame flattened the top and bottom of Home's search field and glass buttons (worst in light mode, PM w116). Whether a slot shows is still its control's own rect. | Implemented; `crates/shell/tests/hosted_present.rs`. Upstream intent: none (Powermove slot API). |
| P-SLOT-KEEP | `native_control::keep_shown` and `native_text::keep_shown` stage every slot now on screen where it is, for a frame that replays the cached view all of them are in: the keepers inside it do not run, and a slot nothing staged is hidden (panel toolbars, search fields and pop-ups went missing for as long as a tab was dragged). | Implemented; `crates/shell/tests/hosted_present.rs` (`occluded_native_control`). Upstream intent: none (Powermove slot API). |
| P-PROMPT-DEFERRED | What a prompt, a dragged view or a tooltip defers (a menu opened in a sheet) is prepainted after it and painted over it. Upstream lays these out after the window's deferred draws and painted theirs without a prepaint, which panicked. | Implemented; `test_deferred_draw_in_a_prompt` in `gpui/src/elements/deferred.rs`. Upstream intent: generic. |
| P-DRAW-UNSEEN | `gpui_macos::draw_unseen(window)` keeps one covered window's display link running while the returned guard is held (`None` when some of the window can be seen). The app holds it for an agent's `capture_panel`: the window server's picture of a covered window stands still, so agents were judging old frames whenever another app was in front. | Implemented in `gpui_macos/src/window.rs`; used by `drawn` in `crates/app/src/panel_bridge.rs`. Upstream intent: none (Powermove captures). |
| P-HELD-FRAMES | A window opened under `gpui_macos::hold_windows()` waits off every display, where it has no `NSScreen`; `start_display_link` stopped there, so the first run's editor never finished opening behind the setup pages and its picture stood still. A held window now takes the main display's frames from the CoreVideo source (as P-OFFSCREEN-CAPTURE does), and goes back to the view's own link when `release_held_windows` puts it on a screen. A saved frame or a cascade given to a held window changes where it will come out (`set_held_place`, read back by `held_place`), never where it waits. A sheet asked for on one waits too (AppKit slides its parent on screen for it): it begins once the window is shown, or never if its owner closes it first. | Implemented in `gpui_macos/src/window.rs` `start_display_link`, `held_place`, `set_held_place` and `child_window.rs` `behind`; used by the shell's `frame`, `apply_frame` and `cascade_from`. Upstream intent: none (Powermove's first run). |
| P-EMBED | GPUI's view may sit inside another view rather than fill the window (Settings' `NSSplitViewController` detail item, PM-375): `content_size` is the view's own frame, pointer and drag positions are offset by the view's origin in the window (zero when it fills the window), native control slots are placed in the view's parent from the view's frame, the drag image is anchored in the view's coordinates, and the accessibility adapter is found on the view's parent. | Powermove-specific; upstream assumes the view is the content view's only child at its origin. |
| P-COMPOSER-UNDO | A composer text view (`TextKind::Composer`) keeps its own `NSUndoManager` (its `undoManager` override), and a text the host sets (`set_value`, `replace_value`, a cancel) clears it: AppKit's typing undo names ranges of the text typed, so after a send emptied the field ⌘Z ran `-[NSUndoTyping undoRedo:]` on the old ranges and aborted the app with an `NSRangeException` (PM-749). Other kinds keep the window's manager. | Implemented; `crates/app/tests/composer_undo.rs` (the real composer view: type, send, ⌘Z; fails without the patch with the same exception). Upstream intent: none (Powermove slot API). |
| P-DROP-SOURCES | Incoming macOS drops accept Finder lists, local file URLs, AppKit file promises and PNG/TIFF up to 512 MiB, in that order. A usable file URL wins over a promise and a bare web link is refused. Workers stage transfers under `media/received/.incoming`, and launch clears abandoned staging. Promise completion counts AppKit callbacks with a deadline. Completed files reach the release position without interrupting a newer gesture. Import leases delete archived or refused copies and preserve registered in-place sources. | Adapted from NativeGPUI’s `0001-accept-browser-promise-and-image-drags.patch` (Apache-2.0). |

### Linux

`gpui_linux` (Wayland and X11) and `gpui_wgpu` came back unchanged from the pinned
commit, in a commit of their own; the patches follow it. The Mac's build has neither.
`gpui_wgpu` lost the manifest edges of the browser and Windows, its benches and examples.
What the Metal renderer draws for a `gpui` primitive, the wgpu renderer has to draw too.

| Patch | What and why | Status / upstream intent |
|---|---|---|
| P-WGPU-30 | `gpui_wgpu` moves from upstream's wgpu to the engine's (version 30, `engine/third_party/wgpu`, with its naga), so that a picture of the engine is a `wgpu::Texture` the window can paint. The workspace's `[patch.crates-io]` names the app's copies. | Implemented. Upstream will move on its own. |
| P-WGPU-SHARED | GPUI's device opens memory of another device on the same card (`VULKAN_EXTERNAL_MEMORY_FD` where the adapter has it), because the engine keeps a device of its own: a long frame of the engine then doesn't hold up the window's. Which card that is, the window chooses, as only it can tell which ones reach its screen: the fastest before the compositor's, and the next where the surface test fails. The engine follows it (`engine-service`, `window_card.rs`). | Implemented. Propose the feature upstream, not the order. |
| P-WGPU-TEXTURE | `Window::paint_texture` on Linux takes an `Arc<wgpu::Texture>` of the window's device (display-encoded sRGB, premultiplied, top-down) and its size, and paints it through upstream's surface pipeline: P-TEXTURE without fences, so what another device drew has to be finished. The texture is let go of when a frame that doesn't paint it is drawn. | Implemented; unit test `a_texture_is_painted_over_what_is_there`. |
| P-WGPU-ERASE | P-ERASE-QUAD for wgpu: the quad pipelines have a second pair that blends destination-out, and the scene's erasing batches use it. | Implemented; test `an_erasing_quad_clears_only_what_is_under_it`. |
| P-WGPU-DOTS | The dot-matrix filter's uniforms and shader entry for wgpu, as the Metal renderer has them. | Implemented; test `a_dot_matrix_draws_its_group_as_dots`. |
| P-WGPU-PIPELINES | A renderer's pipelines are made on threads of their own, side by side, and a frame waits only for those it draws with. Upstream makes all eighteen one after another before the first window shows, which on a driver that never saw them takes seconds. | Implemented; test `pipelines_are_made_beside_the_first_frame`. Propose upstream. |
| P-WGPU-WINDOWS | Windows on the same device share layouts and pipelines for matching surface formats, alpha modes and path sample counts. A new device gets a fresh cache. | Implemented; test `windows_share_pipelines_only_for_compatible_targets`. Propose upstream. |
| P-LINUX-EVENTS | Kinetic wheel steps say `is_momentum`; a keyboard without a keymap is passed over instead of ending the program; the cursors the fork added have their Linux shapes (a cursor the app draws falls back to the arrow); the interface font is Inter, which the text system asks for before the desktop's own. | Implemented. |
| P-WGPU-OBSERVE | P-FEEL-OBSERVE for wgpu (`gpui_wgpu::feel`): the app gets each frame's build time (from its start until it is encoded, without the wait for the surface, ms) and drag/scroll input kinds. Unset: one atomic load a frame. | Implemented for `pm-telemetry` frame summaries. Not proposed upstream. |
| P-LINUX-SCREENS | `App::screens()`: how many screens there are and the largest scale among them. `displays()` has no scale, and on X11 it has one display for all monitors. | Implemented for `pm-telemetry`. |
| P-LINUX-CAPTURE | `render_to_image` of Wayland and X11 windows with the feature `frame-capture`. | Implemented. |
| P-LINUX-FILES | `PathPromptOptions` has a title, a folder to start in and the extensions to offer (the Mac ignores them; the app has its own panels there), and a save dialog filters by its name's extension. Files and images go to and come from other programs' clipboards as themselves; upstream only had text out, text and images in. | Implemented; the list format has a unit test. Propose upstream. |

Not carried over from Metal, because they only save memory or time: P-PACKED-PATHS and
the release of idle targets. The example `gpui_linux/examples/window.rs` shows a window
with all of this; `tools/linux/desktop.sh` runs it without a screen.

### Ownership and colour

`NativeTexture::from_borrowed_raw` bridges objc2-metal to metal 0.33: non-null,
live +0 pointers are retained to +1 exactly once, then released by owned wrappers.
The caller pins its wgpu HAL resources until that retain completes. The producer
signals the supplied value from its queue, and must not rewrite/recycle the source
while any scene or command-buffer lease remains. Completion is sampling complete,
not scanout, and callbacks must be short/nonblocking. Removing UI references is not
permission to recycle. The CPU never waits for the producer event.

RGBA16F support is **not** HDR presentation. The engine must convert extended-linear
content into display-referred SDR sRGB for this BGRA8 GPUI target. S3 owns EDR output
in the below-slot layer. The API cannot infer the encoding from a pixel format;
incorrect producer tagging is still a contract violation. Device owners must retire
all cached sources on device loss; failed consuming submissions also retire their
sources. Real device loss and the wgpu-30 bridge remain integration tests for S3.

### Composition limitations

S2's host paints a synthetic fixed layout, not a production docking manager.
It publishes ordered slots, masks/transforms, interactive and occluding regions,
compat overlay rectangles and accessibility order. Affine inverse/clip math is
covered in CPU tests; native placement currently supports translation only.
Overlay geometry is a fixed synthetic DOM fixture, not an asynchronous S5 channel.
WKWebView is clipped to panel + overlay union, never composited full-window.
Native pointer capture is delegated to AppKit; deterministic model capture is
separately tested. S2b verifies the foreign-child tree and programmatic focus/actions
without the screen. Native drag/clip coverage, resize lag, spoken VoiceOver,
keyboard/IME handoff and glass appearance still require live verification.

The glass implementation copies NSToolbar/material/control placement from
`apps/mac/crates/glass`, with pre-26 and Reduce Transparency material fallback.
Solid GPUI panels and viewer surround never use glass. Refraction above GPUI is
only the native-content transport and child field menu. In-window GPUI-child glass
would be below-band; it must not be implemented with an above-slot native bar.
The pooled menu uses the public CASpringAnimation duration/bounce initializer
(0.32/0.15), scale 0.96 → 1, non-bouncing 0.12 exit and 0.15 Reduce Motion fade.
It resumes from current presentation values; velocity continuity, keyboard/typeahead,
glider and all transient kinds remain incomplete.

### P-A11Y implementation and pin assumptions (S2b, 2026-11-01)

Shell accessibility follow-up (2026-11-01): `composition_accessibility::focus`
also forwards a native first responder outside the published slots (AppKit's
standard toolbar). Previously its ring was visible but the content adapter
returned no AX focused element because GPUI did not own focus. It uses the
responder's real focused element or AppKit's unignored ancestor, without copying
native controls into AccessKit. `apps/native/scripts/shell-ax.swift` checks the
external AX focused element alongside the keyboard walkthrough. The fallback
only considers native responders outside the content adapter, avoiding a call
back into that same adapter when a popup restores the initial responder.


The pinned `accesskit_macos` 0.26.3 `SubclassingAdapter` exposes only AccessKit
platform nodes. It cannot accept an NSView child. We retain it, then wrap its
**actual window content view**, which is separate from GPUIView. The adapter's
single `Role::Window` root remains in the tree. A second, per-instance wrapper on
that root merges `accessibilityChildren` and `accessibilityChildrenInNavigationOrder`.
This preserves GPUI's AXParent relationships rather than flattening its root.
Both wrappers add no ivars; weak, main-thread registries locate their state.
Teardown restores the original classes before the upstream adapter is dropped.

`AccessibilityItem::Gpui(AXIdentifier)` selects an exposed direct root child;
`Native(NSView)` inserts that slot's unignored AppKit accessibility elements;
`RemainingGpui` preserves all other GPUI children in their original order. A native
control may expose its cell rather than its NSView. Using AppKit's unignored-child
API avoids an AXUnknown wrapper and duplicate identifiers. Missing anchors cannot
drop GPUI children; duplicate object identities are emitted once. Nested GPUI
subtrees stay intact: a host that needs an insertion point must publish a direct,
exposed root child with a stable identifier. Z order and reading order are distinct.

The host publishes the retained order in its present callback, with slot frames.
AX getters read that snapshot without entering the host or taking GPUI's window
mutex. Native elements keep their own frames, actions and text interfaces; their
AXParent is the retained AccessKit root. Removal/unregister clears overridden
parents. Structural changes post an AppKit layout notification asynchronously,
after the draw lock is released. Ordinary pointer-hit callbacks avoid copying the
accessibility snapshot.

The content-view AX hit test uses AppKit's ordinary composition hit test, including
slot clipping, then delegates to the winning native slot. GPUIView forwards its AX
hit query to the content adapter. GPUIWindow/GPUIPanel use AccessKit's standard
focus forwarder. Native focus queries use WebKit's actual responder for a remote
DOM element and the owning NSControl for its shared field editor. An AccessKit
Focus action makes GPUIView first responder before updating GPUI's logical focus. GPUIWindow/GPUIPanel also observe
successful `makeFirstResponder:` changes and queue AccessKit host-focus updates
after the native action unwinds. Host focus requires GPUIView itself to own the
responder; a native slot in the same key window must clear the previous GPUI
node's AXFocused flag. The adapter is shared through a main-thread RefCell so this
synchronization never enters the GPUI window mutex or re-borrows AccessKit's tree
during an AX action. The external probe verifies losing and regaining AXFocused
as well as the application's focused element.

The root shape, upstream subclass implementation and native control behavior are
pin-specific assumptions to recheck at each GPUI/AccessKit rebase. No system-wide
method swizzle, WebKit DOM mirror or new AccessKit dependency fork was introduced.

### P-TEXT/P-120 pass (2026-11-01)

This is an **implementation / screen-free test pass**, not a 120-Hz or S2 gate pass.
The session locked before the after-patch display and OS IME checks; those are open.

- **P-TEXT:** `gpui_macos::native_text::NativeTextSlot` owns real `NSTextField`
  and scrollable plain `NSTextView` editors. Primary/multiline fields stay native;
  dense text/number fields become native only while editing. Geometry and inherited
  rectangular clips are staged from GPUI paint, then applied in the composition's
  `CATransaction`. No custom `NSTextInputClient`, key injection or marked-string
  conversion is installed. AppKit keeps its field editor, responder chain, undo,
  selection, marked text, contextual Services, dictation and emoji input. Spell
  check/correction is enabled for text (disabled for numbers). Writing Tools uses
  the system default behavior where the selector exists; actual system availability
  remains an OS/account/hardware condition, not an emulated feature.
- **P-TEXT / AX:** live native editors join the retained composition reading order;
  an explicit `accessibility_item()` lets the host anchor one at a panel position.
  Otherwise managed text editors are appended, with identity deduplication.
  Visibility changes/removal notify the existing P-A11Y adapter; drop removes the
  native subview and parent override. Placement currently supports rectangular
  clipping and translation, matching the existing S2 host limitation.
- **P-TEXT / shell:** `pm_shell::text::TextField` renders dense values in GPUI and
  overlays an identically sized native slot while editing. Number validation runs
  at commit, allowing incomplete/marked strings during editing; invalid values or
  Escape restore the previous value. Change/commit/cancel events wake GPUI through
  a channel. Primary and multiline kinds use the same component API. The shell and
  popup key monitors return marked-text events directly to AppKit. Native Edit
  menu roles expose spelling, Writing Tools and Emoji & Symbols; Services retains
  its standard application menu. No dictation permission is requested by tests.
- **P-REQUEST-CLOSE:** `Window::request_close` asks the callback of
  `on_window_should_close` and removes the window when it agrees, for a close
  button the app draws itself.
- **P-120:** retain the existing per-display CoreVideo link and its safe immortal
  registry. Starting an already subscribed display is now a no-op; a display move
  changes subscriptions, and occlusion/no-screen stops them. No fixed 60-Hz timer
  or unsafe display-link teardown was added. ProMotion pacing still needs an
  unlocked run. `PM_FRAME_PACING=1` records the **GPUI layer's** drawable timestamps;
  zero timestamps are unknown, never successful presentations. CPU phase timing
  remains opt-in through `ZED_MEASUREMENTS=1`.
- **P-120 / composition:** `MacWindow::draw` releases the window lock before the
  slot transaction commits. The commit runs AppKit's display cycle, whose cursor
  rect reset takes the same lock; holding it deadlocked the main thread whenever
  the viewer slot moved.
- **P-120 / sync paint:** `display_layer` and `window_did_change_key_status`
  invalidate the window's display link before their synchronous `nextDrawable`
  paint (`release_display_link_for_sync_present`; Core Animation raised on any
  window resize or key change, even with the link paused); the next start
  attaches a fresh link. While a link owns the layer, `MetalRenderer::draw`
  without a link-supplied drawable returns `false` and the window repaints on
  the link's next update, never calling `nextDrawable` (HANDOFF P-120 rule).
- **P-120 / headroom candidate:** S2 caches its unchanged native viewer pattern and
  clip masks, and gives the 1,000 static texture tiles a cached GPUI entity. The
  fresh 60-Hz producer is separate; texture leases/fences remain intact. This uses
  GPUI's existing invalidation-aware `.cached(...)` API; it does not introduce a
  second scene cache.

Tests: the native AppKit probe checks multiline/UTF-16 marked text and commit,
spell/undo configuration, clipping, equal dense/native geometry and teardown,
then reruns the original foreign-child AX bridge probes. A real headless GPUI
regression test confirms twelve parent invalidations reuse an unchanged child,
identical rendered pixels, and a child notification invalidates its cache.
Upstream intent is an
optional native text-slot facility and idempotent frame-source start; no submission
has been made. No measurements from a locked or occluded session certify pacing.
- **P-TEXT / canvas kind:** `TextKind::Canvas` is an invisible `NSTextView`
  (alpha 0, inside a hit-test-transparent host) that owns typing, IME, dictation,
  emoji and spelling while the app draws the text from its engine. It reports
  `Selection`, editing chords (`Key`) and `Blurred` instead of committing, keeps
  its last placement when a frame skips its host's paint (so it stays first
  responder), and shows the system insertion point (`NSTextInsertionIndicator`)
  at a caret rectangle the host stages. Its context menu (`context_menu`)
  opens on the run-loop turn after the click, never inside GPUI's event
  dispatch: menu tracking runs GPUI's tasks, which need the app the
  dispatch still holds (PM-631).
- **Development review frames:** debug builds with `PM_NATIVE_DRAW_OCCLUDED`
  set keep an occluded window's display link running, so background lane checks
  see live frames without raising a window. Release builds always pause it.
- **Hosted views and the frame that carries them:** `MacWindow::draw` moves
  AppKit slots only in a frame that reaches the screen with them, and decides
  what the frame does before it touches one (`composition::step`):
  - Nothing would move (`composition::pending`: the text and control slots
    compare what the last paint staged with where they stand; a registered
    host answers through `composition::set_pending`): the scene goes into the
    `CAMetalDisplayLink`'s drawable and the main thread waits for nothing.
  - Something would move: a link's drawable is shown at the link's own time,
    after the slot transaction, so the window changes pace
    (`composition::Pace::Direct`). The link is invalidated once, a plain
    `CADisplayLink` keeps the frame callback, and drawables come from the
    layer through `metal_renderer::DrawableSource`: a thread calls
    `nextDrawable` (it may wait there) and the main thread takes one that
    has arrived and has the layer's size, or none. A frame with none in
    hand draws nothing and moves nothing; the next tick tries again. Frames
    present with the slot transaction. The window stays direct for the
    whole scroll or drag and goes back to the link when nothing has moved
    for `composition::DIRECT_LINGER` (0.5 s), no frame is waiting and no
    drawable is on its way (the layer must not be asked while a link owns
    it).
  - A link drawable of the size before a resize is passed over; after three
    in a row the window goes direct, where the layer hands out the current
    size. No path draws a scene into a drawable of another size
    (`MetalRenderer::draw` refuses one too). This guard is in every Metal
    window, with or without hosted views.
  Where the main thread still asks the layer itself: AppKit's synchronous
  paints (`displayLayer:` in a live resize, a tab coming forward), and one
  frame after a host with no `set_pending` (native extension panel bodies)
  has already moved its views under a link. `allowsNextDrawableTimeout` is
  on, so those waits end after a second at worst. Frame cost: in the direct
  pace every frame waits for its command buffer to be scheduled
  (`presentsWithTransaction`), which the link pace does not; stable windows
  never enter it. `PM_GPUI_PRESENT_TRACE=1` prints one line per draw (path,
  moved, milliseconds on the main thread including the transaction commit,
  milliseconds waiting for a drawable). Contract tests:
  `crates/shell/tests/hosted_present.rs`.
- **A slot belongs to the paint that staged it:** `composition::painted`
  counts a view's paints; a slot's staged geometry carries the number of the
  paint that staged it and a present places only what the last complete
  paint staged. A control staged by a paint that never reached the screen
  (no drawable, or a draw nobody presented) is not placed over a later scene
  that left it out.
- **A scene shown again moves no hosted view:** `PlatformWindow::painted`
  (called at the end of `Window::draw`) tells the platform a new scene
  follows. GPUI keeps presenting the last scene for a second after fast
  input; such a `draw` staged nothing, and placing slots from it hid every
  hosted control and field until the next paint.
- **A line that fades:** `Styled::text_fade` (`TextOverflow::Fade`) keeps one
  unwrapped line whole and fades its last points where its room ends, through
  the content mask's edge fade. Text that wraps ends in an ellipsis instead.

### Snapshot view transitions

`Window::paint_snapshot` (under the existing `frame-capture` feature) paints a
prepainted subtree into the frame as usual and pictures a copy of exactly the
operations it added offscreen. (Painting into a temporary scene instead broke
cached views, whose recorded paint ranges then indexed the wrong scene.) This lets a transition freeze
its own children without capturing the display or including its live overlay.
The native Metal window exposes its retained `metal::Device` through the existing
`gpu_context` hook, so custom surface producers use the renderer's device rather
than guessing the system default. The Metal layer explicitly declares sRGB:
packed `NativeTexture` surfaces contain display-encoded sRGB, and ColorSync must
convert those colors for a Display P3 display. No new scene primitive or shader
pipeline is added to GPUI for the wave itself.
`Window::paint_snapshot_gpu` pictures the same operations into a GPU texture
(`GpuSnapshot`: texture, event, value) through `PlatformWindow::render_region_to_texture`
(Metal window and headless renderer): no readback, no CPU wait, no upload. A
transition prepared from it waits on the event on the GPU, so its capture
costs no stall.
A window at the status level (25) or above keeps the frame it asks for:
`constrainFrameRect:toScreen:` returns it unchanged, so Powermove's first-run
stage covers the whole screen, the menu bar's strip too (AppKit otherwise kept
the full-screen borderless window under the menu bar).
