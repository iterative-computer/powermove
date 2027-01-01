# Vendored naga 30.0.1

Upstream: crates.io `naga` 30.0.1 (gfx-rs/wgpu, `naga/`), MIT OR Apache-2.0
(`LICENSE.MIT`, `LICENSE.APACHE`). Patched in through `[patch.crates-io]` in both
workspaces that build the engine, `engine/Cargo.toml` and
`apps/native/Cargo.toml`, like `third_party/wgpu`.

Three changes for Vulkan and two for Metal.

On Vulkan, `!(a > b)` of two floats (and the other five comparisons) is written
as the one comparison that is its opposite, for a NaN too, `negated_comparison` in
`src/back/spv/block.rs`. NVIDIA's compiler (driver 595.112) took upstream's
comparison and `OpLogicalNot` for true inside a branch on `a > b`, and left out
the camera curve of Color Space Transform. Two tests named `negated_comparisons`
hold it: `pm-glsl`'s looks at the program and needs no card, `pm-gpu`'s asks the
card, also for the forms that were never wrong.

Also on Vulkan, `a != b` of two floats is `OpFUnordNotEqual`, true for a NaN;
upstream writes `OpFOrdNotEqual`, and a shader that looks for a NaN with
`x != x` never finds it. The same two tests hold it.

Everywhere but on Apple's systems, what a pipeline's constants switch off is
left out before the program is written (`src/back/switched_off.rs`, called at
the end of `process_overrides`). Studio's tracer is one shader with some forty
switches; Metal's compiler drops what is off at once, NVIDIA's works through all
of it first: 62 to 88 s for a program that takes 2 to 6 s without those parts.
`pm-gpu`'s `switched_off` test runs each form twice, with its switches as
constants and read from memory, and wants the same answers.
`PM_KEEP_SWITCHED_OFF=1` turns this off, to compare the two after a new driver
or a new naga.

On Metal, a loop is written `while(loop_on)` instead of `while(true)`, where `loop_on` is a
`true` read once, before the loop, from a `volatile` variable. Metal's compiler
(macOS 27.0, M4 Max) gets some loops wrong when it can count their turns: one in
twelve of our random loops with a `continue` or `break` on a setting gave another
number than the same loop worked out in Rust, and none of 120,000 programs did
written this way. Typical 4K effects run within 4% of the time they took.
`pm-gpu`'s `loops` test holds some of them.

Also on Metal, a ray query that only wants the nearest (or any)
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
