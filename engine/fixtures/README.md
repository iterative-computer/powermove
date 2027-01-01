# Engine media fixtures

Tiny, deterministic media files shared by the engine crates' tests, the native engine service tests, and the parity corpus generator (`engine/corpus`). They were the Electron app's e2e fixtures (`apps/desktop/e2e/fixtures/`, formerly `spikes/fixtures/`). Run `./gen.sh` from any working directory to regenerate every fixture and `fixtures.json`. The script uses only generated FFmpeg filter sources; it does not depend on external media.

## Video contract

- 160×90, 30 fps.
- Normally 2.0 seconds: solid RGB red `[255,0,0]` from 0–1 s, then solid RGB green `[0,255,0]` from 1–2 s.
- Verify green at 1.5 s and red at 0.5 s. If a ProRes size cap forces a 1.2 s fixture, `fixtures.json` changes its verification points to 0.9 s and 0.3 s.
- Audio, where present, is a 440 Hz stereo sine at 48 kHz and approximately −12 dBFS peak.
- Alpha fixtures have an opaque colored left half and a fully transparent right half. Sample color in the opaque half (for example x=40, y=45); inspect alpha in the right half (for example x=120, y=45).

`expectedColorAt` records the source-color contract. Lossy YUV codecs and matrix/range round trips can decode one or two integer levels away from the nominal RGB triplet; verification should use a small tolerance.

## Interactive VP9 regression

`vp9-alpha-threading.webm` is a separate 64×64, 30 fps, one-second
half-transparent red clip for the interactive VP9 threading regression.
It contains generated pixels only. Regenerate it with:

```sh
ffmpeg -f lavfi -i 'color=c=red@0.5:s=64x64:r=30:d=1,format=yuva420p' -an -c:v libvpx-vp9 -lossless 1 -threads 1 -y vp9-alpha-threading.webm
```

## Animation contract

`animated.gif`, `animated-apng.png` (APNG) and `animated.webp` are the same animation in three containers: 160×90, three 100 ms frames of solid red, green, then blue, each with an opaque left half and a fully transparent right half. Importing one produces a 0.3 s clip, so frame *n* is on screen at `t = n / 10`. Chromium decodes all three through `ImageDecoder`, which is how Powermove reads them; FFmpeg cannot demux animated WebP at all.

## Audio size exception

A 2.0 s, 48 kHz, stereo, 16-bit PCM WAV is 384,000 bytes before its header and cannot satisfy the 300 KiB fixture limit. `tone.wav` is therefore 1.5 s (288,000 bytes of samples); all compressed audio fixtures remain 2.0 s. The manifest records the duration.

## HDR stills

`hdr-stills/` holds stills Core Image and ImageIO write on macOS 15 or later (`xcrun swift hdr-stills/gen.swift hdr-stills`): a 64×36 picture whose left half is 18 % grey and whose right half is 0.8 of SDR white in the SDR rendition and 3.0 in the HDR one (light relative to SDR white, linear Rec.709). `still-gainmap.{heic,jpg,avif}` carry the SDR picture with an ISO 21496-1 gain map (headroom 3); `still-hdr-pq.heic` and `still-hdr-hlg.heic` carry the HDR picture as 10-bit BT.2100 PQ and HLG. ImageIO reads SDR white at 203 cd/m² in PQ, so the right half is 609 cd/m².

## HAP

`hap/hap1.mov`, `hap/hap5.mov` and `hap/hapy.mov` are HAP, HAP Alpha and HAP Q: 64×32, two frames of uncompressed texture sections with a different colour (and, for HAP Alpha, alpha) in every 4×4 block column, written by AVAssetWriter in pass-through. No FFmpeg build encodes HAP without Snappy, so `gen.sh` does not make them; `hap/make.swift` does (`swiftc -O make.swift -o /tmp/make-hap && /tmp/make-hap hap1 hap1.mov`). `pm-media`'s `tests/hap.rs` compares their decode with FFmpeg's.

## Regeneration

```bash
cd engine/fixtures
./gen.sh
```

The generator detects the requested FFmpeg encoders from `ffmpeg -encoders`. Missing encoders, failed optional image conversion, or failed HEVC-with-alpha conversion are represented in `fixtures.json` with a non-null `skipped` reason and no output file.

## hevc-alpha.mov (added by the integrator)

`avconvert` rejected `.mov` output in this runtime, but VideoToolbox encodes HEVC-with-alpha directly through ffmpeg — it just refuses a 160×90 session, so this fixture is 320×180:

```sh
ffmpeg -y -i prores4444-alpha.mov -vf scale=320:180 -c:v hevc_videotoolbox -pix_fmt bgra -alpha_quality 0.9 -tag:v hvc1 -an hevc-alpha.mov
```

Verified with `-pix_fmt rgba` readback at t=1.5: left `(80,90)` = `[20,255,7,255]`, right `(240,90)` = `[20,255,7,0]`.

## HEIC in tiles

`still-tiles.heic` is what an iPhone writes, small: a grid of 2×2 HEVC tiles of
64×64 cropped to 100×70, turned by `irot`, with a Display P3 profile and a
`tmap` item. `python3 heic-tiles.py` writes it (FFmpeg with libx265).

## Still AVIF decoder regressions

`still-avif-{400,422,444}-full.avif` and `still-avif-icc-{p3,adobe}-alpha.avif`
are synthetic 192×128 color/alpha ramps encoded with Pillow 12.3/libavif
1.4.2 (4 threads, speed 8). ICC profiles are the system Display P3 and Adobe
RGB 1998 profiles attached to the synthetic samples. They cover monochrome,
chroma conversion and the premultiplied wide-gamut ICC upload boundary.

`still-red-*-12bpc.avif` are Chromium's synthetic 3×3 decoder test images from
[Chromium 152.0.7977.54](https://chromium.googlesource.com/chromium/src/+/152.0.7977.54/third_party/blink/web_tests/images/resources/avif/):
limited-range 420/422/444, alpha, and embedded ICC. Their license follows.
`pm-render/tests/stills.rs` compares each decoded compatibility bitmap's
SHA-256 against a Chromium ImageBitmap upload captured through the app;
the 12-bit RGB source reader retains its original precision. ImageIO rejects
some deep ICC/alpha containers; their level-1 bitmap decodes independently.

```text
// Copyright 2015 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

`still-jpeg-rgb-{baseline,progressive}.jpg`, `still-tiff-{gray8,white8,gray16,gray-alpha}.tiff`
and `still-tiff32f-deflate.tiff` are synthetic decoder regressions. JPEG
uses Pillow 12.3 `keep_rgb`, quality 90. Integer TIFF uses LZW, with stored
white-is-zero metadata for the inverse-gray case. Float TIFF is a generated
RGB float32 ramp in one Deflate strip without a floating-point predictor.
The tests pin Chromium upload hashes for the six exact integer cases and
retain native 32-bit float precision; app composition measurements cover all
seven, including the float case's ≤1 CV decoder rounding difference.

## Apple Log

`apple-log/apple-log-prores.mov` (ProRes 422 HQ, Apple Log) and `apple-log/apple-log-2-hevc.mov` (HEVC Main 10, Apple Log 2) are 64×32, two frames of 18 % grey in the Apple Log curve (Y′ 492 of 10-bit video range), written by AVAssetWriter with the colour properties AVFoundation documents: Apple Log with BT.2020 primaries, Apple Log 2 with no primaries or transfer; both BT.2020 matrix. The log identifier lands in the sample description's `logs` atom (`com.apple.rec2020.apple-log`, `com.apple.apple-wide-gamut.apple-log`), which is how the probe reads them. `apple-log/make.swift` writes them (`swiftc -O make.swift -o /tmp/make-applelog && /tmp/make-applelog apple-log-prores.mov al prores && /tmp/make-applelog apple-log-2-hevc.mov al2 hevc`).
