# Reference mapping and transport checks

This directory is an optional, test-only harness. Blender and Mitsuba are never
app, build, packaging, or download dependencies. See
`docs/studio/cycles-yardstick.md` for
the original corpus and scoring contract. Generated images, scene exports and
reports must stay outside the repository.

The runner now reports every visible material separately, as well as the
existing broad regions. The whole foreground score still includes every
material; unsupported features are not hidden from it.

## Spherical spotlights and many-light sampling

Run the optional reference in an empty background Blender process.

```sh
blender --background --factory-startup --disable-autoexec --python-exit-code 1 --python engine/tools/cycles-yardstick/spot_check.py
cargo test --manifest-path engine/Cargo.toml -p pm-studio --release --test transport_quality -- spot_ light_tree_strata opposing_softboxes --nocapture
```

Both checks compare linear light on a diffuse receiver to the same integrals
for a full beam, a miss and partial coverage. Cycles uses 256 CPU samples.
Studio also checks spatial noise at 16 samples and partial coverage at 64.
The sample counts differ, so these checks measure lighting accuracy only.
The Blender script uses temporary EXRs and removes them when finished.

The 16-light check alternates upward and downward suns. Eight illuminate
the plane, giving a linear response of `0.7 / π` at the center. Studio checks
the same central 8×8 pixels with adaptive sampling both on and off. Compare
the two renderers' `mean` fields directly. Each `expected` value comes from
the analytical result. Studio also reports `relative_rms` against that
result, so bright and dark errors cannot cancel in the average.

The separate Studio motion test measures the error from opposing pairs of
one-sided panels on the first frame and after averaging 16 frames. It reads
linear radiance before denoising, so a frozen sample pattern fails even
when a temporal filter could hide the noise.

## Material conversions

- **Anisotropy is a mapping difference.** Studio stores GGX widths
  `roughness² × (1+k, 1-k)`. Principled uses a product-preserving aspect ratio.
  The harness converts both widths and connects the UV tangent explicitly.
  Principled caps the aspect ratio at 10, while Studio's `k=.85` requests 12.33;
  the remaining cap is reported. Negative anisotropy rotates the tangent.
- **Light between the facets of rough metal was a renderer difference.** Studio
  returned it as a lobe of its own, spread evenly, which veiled metal seen from
  low down (a phone's side was up to 25% too bright). It now scales the one
  reflection, as Cycles does. The two still differ on strongly brushed metal:
  Cycles takes the loss of an evenly rough one there, and a white metal can come
  out half as bright as it should. Studio uses the loss of the brush itself.
- **Lamps are solid to a plain gradient world.** They cast no shadows, so Cycles
  would aim rays at the world through them while its bounces stop at them, and
  some of the light behind every softbox would count. The harness turns that
  sampling off where the world has neither a map nor a sky.
- **Normals and faces follow the renderer.** A face turns its three normals
  together, by their blend. Faces of no size, at the poles of a sphere, are left
  out: Blender lets their empty normal into those beside them.
- **Glass tint is a mapping difference.** Principled applies the square root of
  Base Color at each interface. Its input is squared for fully transmissive
  Studio glass, whose tint applies at each interface.
- **Dispersion is a mapping difference plus sampling variance.** Studio has
  three RGB IORs: `ior + dispersion × .04 × (channel-1)`. The harness renders
  three complete channel-specific IOR scenes and retains the corresponding
  channel. This preserves colored reflections and transmission without adding
  channel-selection noise in the reference. It is not spectral Abbe dispersion.
  `cycles-meta.json` records the number of channel renders. Camera wavelength
  sampling in Studio uses randomized three-path strata; it keeps each path's
  uniform marginal and prevents random channel counts from tinting highlights.
- **Thin film contained a renderer error and a mapping difference.** The old
  RGB cosine multiplier did not model interface energy or spectral bandwidth.
  The engine now integrates polarized Airy reflection, using analytic CIE fits
  and complex conductor indices constrained by F0 and Schlick at `acos(1/7)`.
  Principled interprets F82 as an artist edge-tint parameter when deriving its
  film substrate, so the harness explicitly passes Studio's derived complex IOR
  to a physical Metallic BSDF for uncoated, isotropic filmed metals. Filmed
  layering and spectral/Fresnel approximations remain labeled limitations.
  These inferred optical constants are not measured material data.
- **Sheen and subsurface remain different models.** Energy-layered Charlie sheen and
  Studio's conservative isotropic subsurface walk are not equivalent to Principled's
  layered microfiber and calibrated BSSRDF. The current walk applies base tint
  once at the boundary and does not model path-length-dependent absorption.
  That is a remaining Studio model gap, not a solvable input conversion; its
  region remains scored.
- **The standard reference omits droplet normals.** The wet screen control
  below can reproduce them in a separate Cycles render.

The replay script embeds the small pure conversions in `mapping.py`, so it can
be replayed without importing the repository. Reference reuse verifies the
complete embedded script, scene JSON, placements, dimensions and environment.
For the renderer's RGBA8 sRGB screen texture, a lossless PNG recompression
is accepted only when the decoded channels and metadata match. This lets
different encoder versions share a reference without hiding texture edits.

## Surface photon energy

A three-dimensional normalized stencil is not a surface irradiance estimator.
The photon grid now uses a bilinear tent in the receiver's dominant-axis
projection, whose projected bin represents `cell_size² / abs(normal_major)` of
surface area. Deposited centroids reject neighboring parallel surfaces. The
same eight-word grid layout is retained. The shared WGSL uses half the
hosts' nominal grid spacing to preserve focused peaks; both hosts retain their
existing parameter layout and allocation. Photon emission also includes the
softbox's rim attenuation.

The GPU regression sends light through an IOR=1 sheet. Such a sheet cannot
focus, reflect or tint light, so its receiver must equal the analytic
Lambertian irradiance. Translation and slope cases guard energy and footprint.
Finite cells, coarse/fine blending, surface edges and curved receivers remain
photon-density approximation limits; this pass is not claimed to be unbiased.

The product `caustics` foreground score measures glass/mirror appearance,
**not** the physical caustic landing on the display-only floor. Its catcher
comparison is separate. Use the physical-floor Mitsuba reference in
`engine/crates/pm-studio/reference/compare.py` and analytic sheet test for photon
energy; ordinary Cycles paths under small mesh emitters can have high caustic
variance. MNEE/filter-glossy settings and supported emitter/object combinations
must be verified before treating a Cycles caustic as ground truth.

## Sampling

Final and Refine rigs with at most eight explicit lights sample each emitter
once at a surface or volume event. MIS uses each emitter's conditional density
without a selection PMF in both directions. This removes light-selection
variance; it does more work per path. Live and large light hierarchies retain
single-light sampling. The radiance model and firefly clamp are unchanged.

A four-sample colored-sun test checks direct energy and variance. White-furnace
tests check lossless film energy and neutral dispersion independently of Cycles.
Native ray queries and portable BVH traversal use the same WGSL changes.

Color-matching reference: [Wyman, Sloan and Shirley, JCGT 2(2), 2013](https://jcgt.org/published/0002/02/01/).
The film quadrature constants are reproducible with `generate_film_response.py`.
No Blender or Mitsuba implementation code or rendered lookup images are embedded.

## Shared finite atmosphere

`Atmosphere.distance` now defines a camera-centered sphere for global fog.
Camera, continuation and shadow rays all intersect this same boundary. The
previous per-segment distance budget could change the optical depth of the
same light path after a bounce. Local boxes and spheres use their own bounds;
the global radius no longer clips a separate local volume. Cycles uses the
same sphere, with a small tessellation approximation. Primary miss rays retain
the same maximum fog distance as before. This changes secondary fog lighting
intentionally; saved scene parameters and the GPU upload layout are unchanged.

Analytic absorption tests verify the shared shadow boundary and a local volume
outside the global radius. The former per-segment implementation was 31% too
dark in the isolated test. In the room corpus the raw luminance ratio improved
from .873 to .956 against the same unfiltered reference, removing most of
the exposure discrepancy; stochastic
indirect/volume noise and the diffuse model remain visible.

Narrow coats above rough bases also receive more continuation samples. Only
the proposal probabilities change; BSDF evaluation and the full mixture PDF
retain physical Fresnel weights. An unclamped HDR environment regression uses
four independent 64-sample estimates against a 4,096-sample estimate. Its RMS
noise fell from .1304 to .0843 while aggregate energy stayed within .2%.

## Sheen energy and wavelength correlation

`generate_sheen_lut.py` integrates the Charlie sheen distribution using
Gauss–Legendre quadrature in angle and cosine. The 16×16 table places more
samples near grazing angles and low roughness, where reflectance changes
fastest. The shader reserves the corresponding energy from the base layer
and underlying emission. The table's average uses the same interpolation
as the shader. The tests check the analytic head-on and grazing limits and
independently integrate the interpolated values.

For a matched fiber comparison, run `matrix.py --scenes fiber --keep`
with a fresh output directory for each of the following settings.

| Additional option | Material in both renderers |
| --- | --- |
| None | Original fibers with sheen and anisotropy |
| `--fiber-layers base` | Both optional layers disabled |
| `--fiber-layers sheen` | Sheen on an isotropic base |
| `--fiber-layers anisotropy` | Directional highlights with sheen disabled |

The test binary keeps the original fiber sampling policy when removing
layers. Otherwise the missing layer would also change the denoiser and
the minimum number of samples. Keep the camera, lights, samples and seed
fixed across runs. Compare each
single-layer run with the base before interpreting their combination.
An error in one layer can mask an error in the other. Studio uses Charlie
sheen and Cycles uses Principled microfiber, so some differences remain
even when both conserve energy. The controls require separate reference
caches and are excluded from the standard parity report.

At the first dispersive interface, the three wavelength strata share random
continuation numbers. Each individual channel retains its original marginal
estimator; the correlation removes neutral RGB speckles. An almost
nondispersive glass under achromatic HDR illumination reduces channel RMS from
.5332 to .0218 at 96 samples; its independently seeded converged mean is within
.15% of ordinary RGB glass. Primary coverage and the wavelength-dependent IOR
are retained.

## Regression coverage

`tolerances.json` now covers all eleven scenes at 128×72, 128 Studio samples
and 256 Cycles samples. Mean color error, SSIM and fitted exposure are bounded
separately. These are low-sample drift alarms with explicit margins, not the
quality target or a claim of parity. Set `PM_STUDIO_YARDSTICK_OUT` when invoking
Cargo tests to direct every optional reference artifact to a chosen external
directory. The runner rejects destinations inside the repository.

`studio-reference` also exports `studio-scene.json`, the complete shared scene
contract, alongside its original Mitsuba description. This lets an older
`studio-yardstick --input` replay exactly the same physical-floor geometry.

## Cycles caustic settings

The exporter explicitly enables reflective/refractive caustics and sets Filter
Glossy to zero. Blender factory startup uses Filter Glossy=1, which changes
indirect roughness; the original yardstick did not override that default.
`cycles-meta.json` now records these settings. Caustics still use ordinary paths
under emissive mesh panels. This harness does not configure MNEE, and its
finite-sample catcher image is a poor isolated caustic reference. Use the
physical-floor Mitsuba comparison and analytic photon sheet test for focused
energy and footprint. A 65,536-sample Mitsuba check still finds residual finite
photon-footprint differences; matching the foreground color score alone does
not close that gap.

Reference reuse retains the verified replay script along with the float images.
A result produced by reference reuse can itself be reused safely. Missing or
stale replay proof fails with a request to rerender Cycles; tests cover chained
reuse and stale/missing mapping rejection.

The 128×72 regression keeps a 5.5 GB disk reserve; larger diagnostic runs keep
8 GB. `PM_STUDIO_YARDSTICK_BIN=/absolute/studio-yardstick` lets the Rust test
reuse a matching exporter built from the same checkout instead of retaining a
second Cargo profile. All scenes and quality tolerances still run.

## Denoised stills and moving cameras

Use `matrix.py` on a Metal Mac with Blender and OIDN installed. From the repository root, run

```sh
source engine/env.sh
export OIDN_DIR=/Applications/Blender.app/Contents/Resources
cargo build --manifest-path engine/Cargo.toml -p pm-studio --release \
  --bin studio-yardstick --features yardstick,oidn,metalfx
python3 engine/tools/cycles-yardstick/matrix.py --out /tmp/studio-stills
python3 engine/tools/cycles-yardstick/matrix.py --out /tmp/studio-orbit \
  --scenes interior interior-night interior-white --frames 4 --keep
```

Each run needs a new output directory outside the repository. Use
`--all --list` to inspect the 288 cases without starting either renderer.
`--all` runs 18 base scenes under two lighting setups and two lens settings
from four viewing angles. These are variations on 18 scenes. The default
runs six cases. `--frames` moves the camera two degrees per frame and keeps
Powermove's renderer alive. `--keep` retains intermediate geometry, images
and replay scripts. Failed cases always retain their logs and return an error.

For a suspect black frame, add `--diagnose` to retain the renders and log
the number of lit output pixels in `studio.log`. Adaptive renders also log
sample coverage, raw linear color, guides and both layers before and after
denoising. These extra readbacks disqualify the run from timing comparisons.
A failed adaptive denoise fails the comparison even without this flag.

For adaptive frames, `before-denoise.png` shows the same traced samples as
`candidate.png` with the same display transform and no denoising. Each pixel
in the 16-bit grayscale `sample-counts.png` gives the actual sample count.
The `adaptive_detail` field compares mean signed contrast across thin lines
selected in Cycles. Each line uses the reference sign, so zero means no net
contrast and a negative value means contrast reversed on average. The report
also includes mean sample counts across the frame and at line centers.
Compare several views before attributing a difference to the denoiser.

The three interiors exercise sunlight, six indoor fixtures, and the same
fixtures in a high-reflectance room. Only the last should offer cached
indirect lighting after the first two frames. Check `gi_history_available`
for the renderer's acceptance of prior lighting. Each pixel still checks
visibility. The separate `history` flag tracks temporal reconstruction.

The JSON Lines report includes the selected path, history use, device allocation
snapshot, display SSIM, peak signal-to-noise ratio, mean absolute error, and error
along strong reference edges. The separate `stroke_contrast_mae` measures
contrast loss or overshoot at one-pixel ridges and troughs such as key legends.
It compares the centre luminance with the mean of its two neighbours. Each
horizontal or vertical crossing with both differences above 0.06 in Cycles
contributes once to `stroke_count`. The score is null when no crossings
qualify. These diagnostics leave the existing edge score and thresholds intact.

Identical pixels give a null PSNR. The frame
delta measures the mean absolute difference between the two engines' frame
changes. It includes reference noise and changes in spatial error. It cannot
isolate ghosting. All scores use the full frame and the same display curve,
without exposure fitting. See the per-case warnings for material differences.

For consecutive animation frames, `stroke_delta_mae` measures error in the
change of local stroke contrast at fixed screen positions. It uses the union
of crossings from both Cycles frames so it catches a line left behind after
motion. `stroke_delta_count` counts these crossings once per direction.
The score is null at the start of a sequence, for independent poses and
when neither frame contains qualifying detail. Camera motion and reference
noise can contribute to the error.

To locate a shadow or reflection that differs from the reference, check
`luma_patch` for the 32 × 32 window with the largest mean absolute luma
error. `luma_delta_patch` finds the largest local change in signed error
between frames. It is null on the first frame. Both include dark areas
and use display luma on a 0–1 scale. A persistent brightness offset can
score high in the first measure and zero in the second.

For bright windows and other small lights, `highlight_loss` and
`highlight_excess` report missing and extra brightness separately. Each
pixel contributes only its display luma above 0.60 on a 0–1 scale. A light
shifted by a pixel can contribute to both scores even when average brightness
is unchanged. Both scores average over the entire image, including dark
pixels. `highlight_delta_mae` measures how the signed error changes between
consecutive frames. To find localized flicker, `highlight_delta_patch` reports
the highest mean absolute change in that error over all 32 × 32 windows.
Its `xywh` gives the top-left pixel, width and height, clipped for smaller
images. A zero score has no location. Both motion scores are null without
a preceding reference and error image. These are display diagnostics.

The sample setting caps adaptive rendering. Native and temporal paths choose
their own smaller budgets. Candidate seconds include tracing, reconstruction
and readback. Cycles seconds cover rendering with the selected filter and file
readback. Sequence and per-frame wall times include startup and serialization.
The allocation snapshot measures current Metal usage, not peak memory.
Use `run.py` for the original offline scene-linear transport comparison.


### Checking the full still matrix

For a comparison of finished frames, enable the same family of denoiser on
both sides. Cycles uses Open Image Denoise with color, albedo and normal guides.
The default remains an unfiltered Cycles render. Change the Cycles seed to
check repeatability. Keep the first run to compare a new build against the
same float references.

```sh
cd engine/tools/cycles-yardstick
python3 matrix.py --all --denoise-cycles --size 160x90 --keep --out /tmp/pm-reference
python3 matrix.py --all --denoise-cycles --size 160x90 --reuse /tmp/pm-reference --out /tmp/pm-new
python3 parity.py /tmp/pm-new/results.jsonl --size 160x90 > /tmp/pm-similarity.md
```

The 0.995 SSIM threshold is a working goal for each view. The check exits
with 0 if every view reaches it, 1 for a complete suite below target and 2
for incomplete or inconsistent data. A 160×90 sweep exposes differences
quickly. Check important shots again at delivery resolution. For a difficult
view, render two independent Cycles seeds at a higher sample count before
attributing the whole difference to Powermove. See the warnings in the
report, especially for display shadows, dispersion and procedural materials.

### Comparing images at similar recorded render times

Start with an original `matrix.py --all --denoise-cycles --keep` run. The
following command selects all independent stills where the longer recorded
render took at most 1.10 times the shorter one. It then renders two independent
1,024-sample CPU Cycles references per selected pose outside the timed run.

```sh
python3 time_match.py /tmp/pm-reference /tmp/pm-long-refs --render-missing > /tmp/pm-times.json
```

Omit `--render-missing` to require the saved references. The report records
both the number of eligible pairs and the total number of views. It rejects
replayed timings, shared temporal history, diagnostic passes and changed
scene inputs. Keep the same hardware, versions and settings within a run.
For rooms or fog lit by spherical bulbs, run a separate timed matrix with
`--outward-lamps` to match the emitting side of Studio's analytic bulbs.
Use a fresh reference folder for that run. The tool follows the original
lamp setting and rejects mixes of one-sided and two-sided emitters.

The metric compares each timed output at 8-bit RGB precision against the
average of the two undenoised references in display space. `reference_mae`
measures the disagreement between those seeds. `seed_mae` scores each output
against each seed separately. For bright, noisy regions, `pooled_mae` combines
the two equal-sample, premultiplied RGBA estimates before tone mapping.
`pooling_shift` measures how far that target moved from the display average.
The summary credits a lower error only when both seeds and both ways of
averaging agree. The mean error weights every pose equally,
including ties and splits. `residual_mse_255` estimates
squared error after removing reference noise and can be negative for a small
sample. Differences in the underlying material and light models still count.

This is a retrospective subset of the matrix. It can overrepresent difficult
scenes. Timers include each renderer's reconstruction and readback work.
Cycles includes EXR output and reload, while Studio stops before PNG encoding.
The comparison cannot establish equal end-to-end costs or relative speed
across the entire corpus. Use sequence wall times for startup-inclusive costs.

To measure reference noise, render matching frames with two Cycles seeds.
The first argument to `repeatability.py` supplies the fixed Powermove images.
The last two supply independent Cycles renders. The repeat set can be a subset
of the other two runs. Keep all three sets with `--keep`.

```sh
python3 matrix.py --denoise-cycles --keep --scenes macro interior-white --seed 17 --out /tmp/pm-a
python3 matrix.py --denoise-cycles --keep --scenes macro interior-white --seed 823 --out /tmp/pm-b
python3 repeatability.py /tmp/pm-a /tmp/pm-a /tmp/pm-b
```

The diagnostic reports Cycles-to-Cycles SSIM and both Powermove comparisons.
Half the mean squared difference between references estimates the variance
of one reference. The mean product of the two signed Powermove errors estimates
squared error against the expected Cycles image. Both are in squared 8-bit
levels. This assumes independent reference noise and a fixed candidate.
With only two seeds the estimate can be negative. Denoising bias remains in
the expected image. These measurements do not change the per-view target.

`contrast_mse_255` and `cycles_contrast_variance_255` use the same estimates
for local luminance contrast. Each comparison subtracts the average of two
neighbors from the center. The calculation includes every horizontal and
vertical triplet inside the region, so neither noisy reference selects the
pixels. A uniform brightness shift cancels. Like the RGB estimate, the
contrast error estimate can be negative for a small sample. Both contrast
fields are null for crops without a complete triplet.

To isolate a small highlight, add `--scene caustics --region 87 46 26 18`
to the repeatability command for a retained 160×90 caustics run. The region
uses left, top, width and height in pixels. Choose the same box for each
candidate. Full-frame scores remain in the report. Positive `mean_bias_255`
means Powermove is brighter on average in display RGB. A shadow catcher
measures a composited shadow, so use the `caustic_motion` integration tests
for light energy, position and spread on a physical surface.

Add `--motion` to compare how each render changes between adjacent poses.
Keep frame `000` in each sequence and use a different fixed Cycles seed for
each reference run. The report groups overlapping orbits by their starting
pose. The first frame and the first frame after a gap have `motion: null`.
The remaining frames include paired scores for the signed RGB change and
its local contrast, including the selected region. A persistent brightness
offset cancels in this measurement. Read the still and motion scores together.

Use `change_response` to check whether a reflection or a narrow stroke
changes as strongly as it does in Cycles. A frozen image scores zero.
Matching changes score one. A negative score indicates reversed changes.
Blur, lag and differences in the underlying materials can all lower this
score. A value near one can still hide unrelated flicker, so also check
`residual_mse_255`.

The calculation uses signed RGB changes. It divides the average product of
the candidate and the mean reference change (`aligned_change_255`) by the
average product of the two independent references (`change_power_255`).
Both products use squared display levels. The ratio is omitted when
reference noise equals or exceeds the estimated signal. To summarize a
sequence, sum each product over matching transitions before dividing.

Use `--motion-summary` for a report with both per-frame results in `frames`
and totals for each contiguous sequence in `runs`. Gaps split a sequence.
An isolated frame has zero transitions and no motion score. Each run fits
one response using all its transitions, including the noisy ones. The same
noise check applies to the pooled signal and separately to a requested crop.

`response_mse_255` estimates how much motion error a single change in
contrast can explain. It equals the reference change power times the
squared difference between the fitted response and one. Subtracting it
from the total motion error gives `remaining_mse_255`. This can include
position errors, delayed changes and flicker. It cannot distinguish those
causes by itself. Finite reference noise can make the estimate negative.
Both fields are null when the pooled response cannot be measured.

### Wet screen control

The standard wet scene renders procedural water beads only in Powermove.
To measure the effect of including them in Cycles, use `--scenes wet`
and repeat with `--scenes wet --wet-beads` in a separate output directory.
Keep the seed, camera, dimensions and sample settings fixed. The optional
exporter uses the same hashed bead centers and radii, then evaluates the
nearest overlapping spherical cap at each ray hit. It tilts both base and
coat normals on the upward-facing planar screen. This models shading only.
The control adds no water volume, absorption or silhouette geometry.

The two reference scripts are distinct, so their caches cannot be mixed.
The standard parity check excludes the control. When measuring edges,
use a fixed mask for both comparisons since the beads introduce new edges.

### Emitter visibility

For a separate check of round lights, run `matrix.py --closed-lamps` with
the same scene, resolution and sample counts in a new output directory.
The regular Cycles comparison hides explicit emitters from shadow rays.
This allows light from the far side of a two-sided sphere to travel through
its near side. The control lets sphere and spot emitter meshes block those
rays. It also allows bulbs to cast shadows on each other, which Studio's
analytic lights do not do. Panel lighting is unchanged. The two scripts
cannot share cached references. The regular parity check rejects control
rows so that changing the reference cannot improve its score.

`--comparable` leaves out what the two renderers define differently: a lamp
that stands before another lamp, which hides it from some ways of sampling and
not from others, and metal brushed further than Principled can. Use it for the
product scenes, whose rig has a large lamp over the small ones.

To isolate emission from occlusion, use `--outward-lamps` instead. This
applies the panel shader's front-face test to sphere and spot meshes while
leaving them invisible to shadow rays. Compare the same pose and seed in
three folders. The ordinary reference versus outward emission measures
back-face light. Outward emission versus closed lamps also tests occlusion
by other bulbs. Mesh tessellation and sampling noise can still affect both
comparisons. This control has its own exporter and is excluded from parity.

Each group of four poses shares scene setup and resets history between poses.
The sampling seed stays fixed across poses and moving frames. During a camera
move, temporal reconstruction retains history and advances its own jitter
sequence. Reuse compares the exporter, scene,
placements, display texture, environment map and relevant render settings
for each frame. It rejects ambiguous poses. Use the original reference folder
for subsequent comparisons. Replayed frames have no Cycles wall time.

Analytic studio skies and environment maps both light the shadow catcher
according to their radiance. In an unlit scene the catcher leaves the backdrop
unchanged. Both engines use a dark backing on one-sided panels. The back
absorbs reflected and indirect rays without emitting light.

## Comparing motion and stills across builds

Use the same options for both runs. Retain the first run and reuse its Cycles
frames to avoid reference sampling noise. For example, run these commands
from this directory, rebuilding the candidate between them.

```sh
python3 matrix.py --out /tmp/studio-before --scenes hero interior glass --frames 12 --cycles-samples 512 --keep
python3 matrix.py --out /tmp/studio-after --scenes hero interior glass --frames 12 --cycles-samples 512 --reuse /tmp/studio-before --baseline /tmp/studio-before/results.jsonl
```

The second run writes `comparison.json` and exits unsuccessfully on a
regression. Each image carries a fingerprint of its displayed Cycles target.
Regenerate older reports without fingerprints. The check rejects different
references, devices, sample settings, missing frames and diagnostic runs.

The default limits flag SSIM losses above 0.002 and individual RGB, edge,
stroke or temporal error increases exceeding both 3% and a quarter of a
display level. They also flag increases over 10% in warm p95 render time
or 5% in maximum observed GPU allocation. Repeat speed failures on an idle
machine. These are engineering thresholds. The renderer timer excludes PNG
encoding and display presentation. Device allocation samples exclude CPU
memory and may miss transient peaks. First-frame times are reported separately.

To find a single hitch that p95 can hide, check `warm_max_ms` and
`warm_over_budget_indices` in each view. The indices are relative to the
start pose. Frame zero is excluded. `warm_longest_over_budget_run` counts
consecutive renders exceeding 1/30 second. These fields describe render
time only. Use a display trace to check whether frames reached the screen
on time.

Before attributing a speed change to the renderer, check
`path_changed_frames`. Each view lists the affected `path_changed_indices`.
Its `path_runs` record the first frame of each strategy or history change.
Missing information appears as `null`. A different policy can be intentional,
so the report flags it separately from regressions. Frame zero must start
without a previous output image. Its final pass can still use lighting from
an earlier warmup pass within that same frame.
