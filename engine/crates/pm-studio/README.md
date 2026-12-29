# pm-studio

Studio, Powermove's product-shot renderer. Design and roadmap:
`docs/3d-studio-redesign.md`. One GPU path tracer serves every quality tier,
the desktop's native host and its WebGPU fallback. The measurements below
retain the original Phase 0 product-scene baseline.

## What it renders

- Layered material (OpenPBR subset): metal or dielectric base with GGX
  specular (visible-normal sampling), a clear coat, rough dielectric
  transmission, and emission — optionally the display's screen composition
  (a texture), so a product's screen shows real content.
- Rectangular softboxes with soft rims, light sampling with multiple
  importance sampling, and a dark studio dome so glass stays black.
- **Light by pointing**: `Softbox::for_highlight` places a softbox so its
  reflection lands on a chosen point as seen from the camera.
- A seamless backdrop that keeps its exact display color (`#F6F5F8` in the
  reference film) and a floor that only catches shadows and contact
  occlusion.
- A thin-lens camera (focal length, f-stop, focus point).
- Final/Refine trace full coat paths and attenuate emission through the coat.
  Live splits near-mirror coats (cover glass, lacquer) to stabilize highlights.
- Exposure → Khronos PBR Neutral → sRGB.

## Tiers

| Tier | How |
|---|---|
| Live | Half resolution, 1 sample, 2 bounces, cheaper floor shadows; edge-aware à-trous denoise of the noisy part only (direct screen emission is exact) |
| Refine | Accumulates 1-sample slices while nothing changes |
| Final | Adaptive samples with a minimum floor, maximum ceiling and time budget; 8 bounces and Open Image Denoise |

## Run

```sh
cargo run --release -p pm-studio --bin studio-spike -- --out /tmp/studio --scene all --size 1920x1080
# turntable frames:
cargo run --release -p pm-studio --bin studio-spike -- --out /tmp/studio --scene edge --frames 96 --frame-spp 48
```

### Hardware ray tracing

When the GPU offers ray queries (wgpu's `EXPERIMENTAL_RAY_QUERY`, on Metal
for Apple silicon), the tracer's `intersect` becomes a ray query against a
Metal acceleration structure built from the same triangles; everything else
is the shared WGSL. `--no-rt` (or `STUDIO_NO_RT=1`) uses the software BVH.

M5, 1920×1080, 2026-10-30 (same build, same frames; images match within
noise):

| Scene | Triangles | Live: hardware / software | Final 256 spp: hardware / software |
|---|---|---|---|
| hero | 4,196 | 4.1 / 5.9 ms | 3.5 / 7.3 s |
| chrome | 77,228 | 5.3 / 14.0 ms | 8.2 / 22.6 s |
| materials | 221,184 | 5.0 / 11.7 ms | 6.3 / 14.4 s |
| caustics | 110,592 | 4.5 / 9.6 ms | 4.7 / 10.7 s |

The app runs on WebGPU, which has no ray queries, so it keeps the software
BVH until browsers expose them.

### Checked against a reference renderer

`studio-reference` renders a neutral scene (rough plastic, rough gold, clear
glass and polished chrome spheres on a grey floor under one softbox) as
linear radiance and describes it in `scene.json`; `reference/compare.py`
renders the same scene in [Mitsuba 3](https://www.mitsuba-renderer.org)
and compares them region by region:

```sh
cargo run --release -p pm-studio --bin studio-reference -- --out /tmp/ref --spp 1024
pip install mitsuba numpy pillow && python crates/pm-studio/reference/compare.py /tmp/ref
```

At 1024 samples (2026-10-30), Studio ÷ Mitsuba mean luminance:

| Region | Ratio |
|---|---|
| Gold, glass, chrome spheres | 1.008, 1.003, 1.002 |
| Floor in front of each sphere (shadows, contact, the glass caustic) | 0.98–1.00 |
| Whole frame | 0.998 (mean per-pixel error 1.2%) |
| Rough plastic | 0.89 against Mitsuba's `principled`, 1.24 against `roughplastic` |

Plastic depends on the layering model: Studio follows OpenPBR (specular over
diffuse, energy split by Fresnel); Mitsuba's two models bracket it. The
glass caustic's hot spot is softer than Mitsuba's (the photon grid's cell
size); its total light matches.

The comparison found and fixed two bugs: reflections off glass were counted
about 25× (wrong lobe pdf for transmissive materials), and a dielectric
with specular 0 still darkened at grazing angles (Schlick's term now scales
with the specular weight, as in OpenPBR).

### Final denoising (Open Image Denoise)

With the `oidn` feature, `Renderer::finish_with` runs Intel Open Image
Denoise (Apache-2.0) on Refine/Final frames. Its 64 stratified guide rays
follow near-specular reflection/refraction to the first rough surface, rather
than treating front glass as the visible detail. Both auxiliary images are
prefiltered before HDR/high-quality filtering with `cleanAux`; `inputScale`
uses OIDN's automatic HDR scale on linear, pre-exposure radiance. The backdrop's shadow shading is
denoised too; the screen's emission is added afterwards, so it stays exact.

On Metal, `native/denoise.mm` runs OIDN's networks itself, with the weights
from OIDN's library: OIDN's own Metal device keeps a heap for every
convolution, 0.5 to 2.7 GB at 1080p. Layers run in overlapping windows that
share their buffers, about 150 MB at 1080p, and each value is within one
half-float step of OIDN's. `PM_STUDIO_DENOISER=oidn` hands the work back to
OIDN to compare them, as does a version of its library with other networks.

```sh
brew install open-image-denoise     # or set OIDN_DIR to an OIDN 2.x install
cargo run --release -p pm-studio --features oidn --bin studio-spike -- --out /tmp/studio --scene hero --final-spp 16
```

This writes `<scene>-final-oidn.png` beside `<scene>-final.png`; the CLI's
explicit sample count is a diagnostic override. Desktop exports raise legacy
8–16 spp settings to a 512–1024 sample budget divided among shutter images,
with a dispatch floor of 256 samples per shutter image (bounded by that image's
ceiling). Individual pixels may stop after 64 samples (128 for lens or fog
scenes). A filling caustic photon
map needs 512 samples before per-pixel stopping is trusted; the frame's sample
ceiling and time budget still apply. Offscreen stills use a
256-sample ceiling; exports and agent captures use Final. Unprepared legacy
synchronous preview readbacks retain their four-sample fast path;
prepared agent/export captures use these quality
budgets on both native and WebGPU backends.
Quality requests enable per-pixel relative/absolute-error stopping; a time
budget is checked between GPU submissions after the sample floor (20 seconds
for a Final shutter image, 10 seconds for an offscreen still). Refine remains
interruptible. Masks reuse the completed trace instead of extending the budget.

Sequential exports can reproject the denoised result, with depth/normal/object
rejection and a local color clamp. Near-specular pixels reject first-surface
history: reflected/refracted details do not have that surface's motion vector.
Seeks, cuts, geometry/material changes and quality changes reset history.
The photon map is bootstrapped before camera sampling; sparse nonzero bins
retain their energy. The Final clamp limits indirect contributions while
leaving direct highlights intact. No radius-shrinking photon estimator or
unconditional glossy blur is applied.

`engine/tools/denoise-quality.py` replays native inputs captured by the opt-in
`studio-denoising.spec.ts`, renders raw high-spp references plus chrome,
materials and room-fog corpus scenes, and records SSIM, ΔE00, timings, frozen-
scene temporal RMS, and comparison crops outside Git. The small GPU tests in
`tests/denoising_quality.rs` guard refracted detail against 2048 spp, guide
transport in both traversal paths and rejection of glass temporal history.
References use an independent random stream. Room fog uses 16384 raw samples:
its 2048-sample reference still contains scattering noise, which penalizes a
clean image's SSIM. The quality thresholds stay the same. Raw references above
4096 samples accumulate in equal 4096-sample requests; no denoising or adaptive
stopping is applied to them.

Scenes: `hero` (flat lay with stylus), `edge` (thin silhouette turning to
face the camera), `macro` (shallow focus across the display corner), `back`
(camera bump, lit by a painted highlight), `chrome` (reflection stress test),
`materials` (sheen, thin film, dispersion, glass, brushed metal, wax),
`caustics` (glass and gold under one hard light; `--no-caustics` to compare),
`wet` (droplets on the display).
The tablet and wallpaper are original procedural designs. `mesh::load_obj`
reads OBJ; a `.usdz` converts to OBJ with macOS ModelIO.

## Phase 0 measurements

Apple M5 (10-core GPU, 16 GB), wgpu 30 on Metal, 1920 × 1080 output,
2026-10-29. Live is GPU time per frame without readback; Refine is the time
to 64 samples; Final is 256 samples.

| Scene | Triangles | Live median | Refine (64 spp) | Final (256 spp) |
|---|---|---|---|---|
| hero | 4,196 | 5.1 ms | 0.94 s | 3.7 s |
| edge | 3,860 | 3.6 ms | 0.38 s | 1.4 s |
| macro | 3,860 | 7.2 ms | 1.27 s | 5.3 s |
| back | 3,860 | 8.1 ms | 2.28 s | 9.1 s |
| chrome | 77,228 | 11.0 ms | 3.83 s | 15.6 s |

Against the Phase 0 gate (60 fps Live at 1080p, i.e. ≤ 6 ms of GPU; Refine
clean in ≤ 2 s): Live passes on `hero` and `edge`, misses on the others;
Refine at 64 samples is under 2 s for three of five scenes. Not yet
measured: a base M1 Air. The side-by-side against a reference renderer is
above.

## Known gaps (next steps)

- Speed: a compressed wide BVH for the software path and a GPU upscaler;
  Final at 256 samples should drop well under 2 s per 1080p frame.
- Caustics come from a photon grid (`photons` in `trace.wgsl`); very sharp
  focus lines (a lens's hot spot) are softened to the grid's cell size.
- Isotropic unfilmed metals have multiple-scattering energy compensation;
  anisotropic/film/dielectric compensation, specular anti-aliasing and
  motion blur remain open. Final OIDN denoising is available with `oidn`.
- The desktop viewer, exports and agent captures use this renderer. Document
  and agent contracts are in `apps/desktop/docs/STUDIO.md`; implementation
  coverage and remaining authoring gaps are in `docs/studio/parity.md`.
