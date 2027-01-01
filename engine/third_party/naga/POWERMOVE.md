# Vendored naga 30.0.1

Upstream: crates.io `naga` 30.0.1 (gfx-rs/wgpu, `naga/`), MIT OR Apache-2.0
(`LICENSE.MIT`, `LICENSE.APACHE`). Patched in through `[patch.crates-io]` in both
workspaces that build the engine, `engine/Cargo.toml` and
`apps/native/Cargo.toml`, like `third_party/wgpu`.

Two changes, both for Metal.

A loop is written `while(loop_on)` instead of `while(true)`, where `loop_on` is a
`true` read once, before the loop, from a `volatile` variable. Metal's compiler
(macOS 27.0, M4 Max) gets some loops wrong when it can count their turns: one in
twelve of our random loops with a `continue` or `break` on a setting gave another
number than the same loop worked out in Rust, and none of 120,000 programs did
written this way. Typical 4K effects run within 4% of the time they took.
`pm-gpu`'s `loops` test holds some of them.

Also, a ray query that only wants the nearest (or any)
opaque triangle is written as one `intersector::intersect` call. Upstream writes
every query as an `intersection_query`, which Metal must be able to stop at each
candidate and resume. For Studio's 3D that made every ray dearer than it had to be.

- `src/back/msl/direct_query.rs` (new): finds those queries and writes them.
- `src/back/msl/{mod,ray,writer}.rs`: the calls into it, each marked
  `// Powermove`.

A query is written the direct way when all of this holds. Otherwise it is
upstream's code, unchanged:

- the module was made without ray query checks
  (`ShaderRuntimeChecks::ray_query_initialization_tracking` off, which only
  `create_shader_module_trusted` can ask for);
- every `rayQueryInitialize` has flags that surely hold `RAY_FLAG_FORCE_OPAQUE`
  and at most `RAY_FLAG_TERMINATE_ON_FIRST_HIT` besides;
- nothing uses what `rayQueryProceed` returns, and there is no candidate,
  confirm, generate or terminate;
- the committed intersection is only read field by field, and never its two
  transforms.

`pm-gpu`'s `tests/direct_ray_query.rs` checks both sides of that line.

One difference in meaning: the ray is traced at `rayQueryInitialize`, so a query
that is read without a `rayQueryProceed` (an error in WGSL) has an answer.

Studio's preview guides (`own_query_kernel` in `pm-studio`) keep their queries:
on an M5, Metal's build of that one kernel went wrong with intersector calls. A kernel
that starts to use them should draw one picture twice, byte for byte.

To move to a new wgpu: copy the new release's `src`, `Cargo.toml` and `build.rs`
here, keep `direct_query.rs`, re-apply the marked lines
(`grep -rn "Powermove" src`), and refresh both lock files.
