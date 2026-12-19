# Studio, the 3D renderer

Studio (`engine/crates/pm-studio`) renders every 3D layer. It is built for product
shots: a few objects on a bounded set under soft light, with an exact camera. The
surface around it is specified in
[design/surfaces/3d-studio.md](native/design/surfaces/3d-studio.md); the document it
draws in [scene3d.md](native/scene3d.md) and the commands that edit it in
[studio3d-command-contract.md](native/studio3d-command-contract.md).

## One path tracer, three tiers

One GPU path tracer serves every picture, so what is on screen converges to what is
exported. There is no draft renderer to switch to.

| Tier | When | How |
|---|---|---|
| Live | Dragging and playback | One sample a frame at reduced resolution, denoised |
| Refine | Paused | Keeps adding samples until something changes |
| Final | Export and agent captures | Adaptive sampling with a floor, a ceiling and a time budget, then Open Image Denoise |

On Apple silicon the tracer uses Metal ray queries, and MetalFX where it is available;
elsewhere it walks a BVH in a compute shader. Both paths share the same WGSL.

## Rules

- **Materials follow OpenPBR Surface**: a metal or dielectric base, specular with
  anisotropy, coat, sheen, transmission with dispersion, thin film and emission.
- **Lights are real shapes.** A softbox reflects as the rectangle it is, and can be
  placed by pointing at where its highlight should land.
- **The camera is physical**: focal length, f-stop and focus point.
- **Handles never wait for the renderer.** The engine answers picks and projected
  points; the host draws every handle.
- **Unchanged means not redrawn.** A layer whose inputs did not change reuses its frame.
- **Renders are checked against reference renderers**, which are test tools and never
  part of the app.

Build, sample scenes, quality checks and measurements are in the
[crate README](../engine/crates/pm-studio/README.md).
