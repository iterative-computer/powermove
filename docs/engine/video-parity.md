# Video reading

How a decoded video frame becomes working colour, on every surface:
playback, pause, scrub, thumbnails and export. Quality bar: QUALITY-1 and
QUALITY-2: colour follows the standards the stream's reading names, and
the proof is closeness to a high-precision reference; where today's viewer
departs from the standard, the standard wins. Cleanups against today are rows in
[quality-ledger.md](quality-ledger.md).

## The path

1. **Decode.** One backend policy (`pm_media::decode::backends`):
   VideoToolbox first for H.264, HEVC, ProRes and hardware AV1, in the
   stream's own range; FFmpeg or dav1d only when VideoToolbox refuses the
   stream or cannot produce its format. Display and export frames come from
   the same decoder kind; ProRes decodes to 16-bit `v216` for export and
   10-bit `x422` for display (amendment 6), which differ by nothing a
   10-bit source holds.
2. **Import.** Planes reach the GPU as they are (CoreVideo IOSurfaces, or
   the decoder's own pool memory) and pm-gpu normalizes them to f32 Y′CbCr
   with the format's range constants (`pm_protocol::color::normalization`).
3. **Reading.** `pm_media::probe::color::video_reading` is the one table
   for untagged and partly tagged video, shared with the source monitor:
   tags win field by field; matrix BT.601 for at most 576 lines and under
   1280 wide, else BT.709; transfer the sRGB curve; primaries at those SD
   sizes by BT.601 system, 576 active lines the 625-line system's BT.470BG
   and others the 525-line system's SMPTE 170M, else Rec.709 (owner
   decision VIDEO-SD-1); range limited. Interpret Footage overrides, then the host's per-file
   override, replace it. Image-sequence renditions keep their authored
   BT.601 matrix and Rec.709 primaries (`frame_reading`).
4. **Convert.** The source pass (`shaders/source.wgsl`) reconstructs chroma
   at its siting (`pm_color::chroma`: Catmull-Rom across, the closest of
   the candidates to 4:4:4 truth, `tests/chroma_truth.rs`; linear down for
   4:2:0, which keeps the 4:2:0 export round trip exact), applies the
   matrix, and in float converts primaries (BT.601, BT.2020, Display P3) to
   Rec.709 in linear light. Premultiplied sources convert straight colour.
   SDR transfers are extended, so superwhites and sub-blacks survive for
   every reading; only 8-bit storage or display clips them. PQ and HLG
   are clipped to their 0..1 domain before the tone map.
5. **HDR** (owner decision of 2026-12-02). In an SDR project, PQ and HLG
   video take the reference conversion (`pm_color::reference`): macOS's own
   HDR to SDR conversion, which ignores the stated mastering peak. HDR
   stills and image sequences keep HDR-2's perceptual conversion
   (`pm_color::perceptual`). `hdr.md` states the rule, also for proxies.
   Unsupported HDR readings
   report a named capability failure; the native-engine setting never
   silently routes a frame to the legacy renderer.
6. **Store.** The converted frame is stored at the project's working
   format, and never below half float for 10-bit or HDR sources.

## Invariants

- One reading: no surface, sampling mode or layer level changes a frame's
  colour. The converted-frame cache key holds the interpretation, never
  the surface.
- Source timing comes from source timestamps or its conformed frame grid,
  holding the last frame beyond the source end. No browser seek padding or
  composition-rate offset hides the final frames (`tests/video_end.rs`).
- Preview = export: the same composition time draws identical working
  values when playing, paused and exported (`tests/video_reading.rs`).
- Depth is honoured: storage follows the project, deep sources never pass
  through 8 bits.
- One decoder kind per stream. ProRes 422 decodes to 10-bit `x422` for
  display and 16-bit `v216` for export (amendment 6); for 10-bit ProRes the
  two carry the same codes, and preview = export holds.
- Opening a project never reads a whole video: the probe/index cache keys a
  file by its stamp (device, inode, size, modification and change time)
  and its sampled fingerprint (`pm_media::probe::cache`).

## Proof

`tests/video_reading.rs` renders each clip of `tests/fixtures/video`
(one per behaviour: matrices, ranges, coded padding, 10-bit, alpha, wide
gamut SDR, PQ/HLG, ProRes) at 8, 16 and 32 bits, and compares it with an
f64 conversion of the decoded Y′CbCr and with today's paused and playing
captures. The engine must be within its stated bound at each depth and
at least as close as both captures, on average and on flat-chroma pixels.
PQ and HLG have no capture bar: the captures predate the reference
conversion, so only its independent f64 statement judges them.
The reference shares no colour code with the engine (`pm-reference`,
docs/engine/gate-policy.md): readings are written by hand in `cases.json`,
and `pm-reference/tests/engine_formulas.rs` ties pm-color's matrices, EETF
and range constants to it. `tests/video_compositing.rs` proves video
reaches effects, blend modes and masks exactly as a still does.
The shift from today's paused composition is reported for the ledger.
`e2e/engine-video-end.spec.ts` checks the selected viewer surface, a pinned
viewer snapshot and encoded MP4 at mixed source/composition rates, including
a precomp and holding the final frame. `e2e/engine-video-superwhite.spec.ts`
checks highlight recovery through exposure against an independent grey ramp.

## Performance

`examples/video_bench.rs` isolates native decode and render costs (cold and
prepared first frame, scrub P50/P95, paced playback drops and CPU, frames
rendered for export). It does not include presentation or encoding. A
synthetic WebGL upload comparison cannot establish shipped-app performance:
acceptance requires paired, alternating runs through the actual viewer and
exporter on a quiet machine. Results stay outside Git.

Cold-source preparation uses temporary path sets above small-frame thresholds,
so membership checks do not repeatedly scan every job or cached frame. It still
queues one cold job per file: multiple uncached times from one file are not
prepared in parallel. That startup case remains a profiling target.
