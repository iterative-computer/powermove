# Vendored wgpu 30.0.1 (front crate only)

Upstream: crates.io `wgpu` 30.0.1 (git `40f4a34ebaf56f9a046231f54125ad046239d3f3`,
`wgpu/`), MIT OR Apache-2.0 (`LICENSE.MIT`, `LICENSE.APACHE`). Patched in through
`[patch.crates-io]` in both workspaces that build the engine: `engine/Cargo.toml`
and `apps/native/Cargo.toml` (the app and the engine's own tests run the same
wgpu source). Each workspace's `Cargo.lock` then lists `wgpu` 30.0.1 without a
registry source or checksum and with `pm-perf` among its dependencies.
`wgpu-core`, `wgpu-hal` and `wgpu-types` are unchanged from crates.io.

Four changes: a gate around `Queue::compact_blas`, one pipeline cache for a
whole device, word of each pipeline that is being made (the last three
sections), and deterministic work counters
(`pm-perf`, `docs/engine/perfbench.md`).

- `src/pm_counters.rs` (new): re-exports `pm_perf`'s counters and computes a
  texture descriptor's bytes.
- `src/lib.rs`: `mod pm_counters;`.
- `Cargo.toml`: the `pm-perf` path dependency.
- `src/api/{device,texture,queue,command_encoder,render_pass,compute_pass,render_bundle_encoder,buffer}.rs`:
  one counter line (marked `// Powermove: pm-perf counters.`) at the top of each
  resource creation, `begin_*_pass`, copy, draw, dispatch, `set_pipeline`,
  `set_bind_group`, `write_*`, `submit`, and `BufferSlice::map_async`.

Each line calls `pm_perf::add`: an increment of a const-initialized
thread-local cell, plus (only while a bench has turned on
`pm_perf::count_globally`, never in the app) a relaxed atomic add to a
process-wide total.

Two of the counts are more than measurements: the renderer reads the passes
begun on its thread (`begin_render_pass`, `begin_compute_pass`) to submit a
frame's encoder before it holds more passes than the Metal backend lets wait
unsubmitted (`pm-render`'s `slices.rs`, `relieve`). A move to a new wgpu must
keep those two lines, or a composition of a few hundred blended layers loses
the device again (`crates/pm-render/tests/pass_limit.rs` fails).

Cost when nothing is traced (the app counts always; only a traced viewer
reads the counts). Measured 2026-11-13 on the heaviest range of a real
project (four stacked glows, 1168x656, about 2,800 counted wgpu calls and
158 textures sized per frame, about 4,200 counts in all): one add is 0.5 ns,
so a frame spends a few microseconds of its 65 ms of render-thread CPU
counting. A wall-clock A/B against a `pm-perf/noop` build (every add and
texture sizing compiled out; three interleaved pairs, load 32 to 153) gave
65 ms counting and 68 ms not counting: within the machine's noise, nothing
measurable.

Not counted: `create_texture_from_hal` and `create_buffer_from_hal` (they wrap
memory made elsewhere, such as IOSurface imports), and anything done below
wgpu (`wgpu-hal` or Metal directly, as `pm-gpu`'s `decode_in`, `bridge_out`
and `device.rs` do). To move to a new wgpu: copy the new release's crate here, re-apply
the marked lines (`grep -rn "Powermove:" src`), keep `pm_counters.rs` and
`pm_pipeline_cache.rs` (and `pm_queue_gate.rs`, unless the lock order below is fixed by then), and
refresh both lock files (`cargo update -p wgpu` in `engine` and in `apps/native`):
the two patch entries point at this one folder, so the update is made once.

## Queue gate

In wgpu-core 30.0.1 `Queue::compact_blas` takes the pending writes' lock and
then the command indices', and everything that submits takes them the other way
around. With a 3D shot being made on one thread (which compacts its meshes)
while playback submits on another, both waited forever.

`src/pm_queue_gate.rs` (new; `mod pm_queue_gate;` in `src/lib.rs`) is a
read-write lock taken in `src/backend/wgpu_core.rs`: for writing by
`compact_blas`, for reading by what takes both locks in core (`submit`,
`map_async`, `on_submitted_work_done`, `present`). Submissions still pass each other, and a compaction only
records commands, so it holds them up for microseconds.
`apps/native/crates/studio3d-engine/tests/queue_locks.rs` hangs without it.

## A device's pipeline cache

The engine makes pipelines in some fifty places, and a driver can take seconds
over one. `Device::set_pipeline_cache` gives a device one `PipelineCache` for
every pipeline that names none of its own, so what was compiled can be kept
between runs; `Device::cached_pipelines` counts those that are finished, which says when there is
something new to keep. Without a call nothing changes.

`src/pm_pipeline_cache.rs` (new; `mod pm_pipeline_cache;` in `src/lib.rs`), a
field of `CoreDevice`, the three `cache:` lines and the three `count()` calls in
`src/backend/wgpu_core.rs`, and the two methods in `src/api/device.rs`. The
app's file is `apps/native/crates/engine-service/src/pipelines.rs`.

## Word of a pipeline being made

`watch_pipelines` calls a host's function when a pipeline begins to be made and
when it is there, with its label and the time it took, so a program can say why
it waits. Without a call nothing changes. `watched` tells of a thread that waits
for a pipeline another one makes.

`src/pm_pipeline_watch.rs` (new; `mod` and `pub use` in `src/lib.rs`) and the
three `watched(..)` calls in `src/api/device.rs`. pm-gpu's `pipeline_watch` test
holds it.
