---
name: even-levels
description: Every voice at one steady level, nothing jumping out or dropping away, and the finished mix at the loudness the platform expects.
---

# Even out the levels

Nobody should reach for the volume.

## Voices first
- Measure each recording: `pm.audio.loudness(clip)` (integrated LUFS, range, peak).
- Match recordings to each other, so a cut between microphones or days doesn't change how loud the speaker is. Set each recording's gain once for all its clips (`pm.audio.set(clips, { gain })`; 0.5 ≈ −6 dB).
- Two people on one recording (an interview, a call): `pm.audio.evenSpeakers(clips)` brings each voice to one level from the dialogue read's speakers (who says each word, and how loud each voice is), with a short ramp where the speaker changes inside a clip.
- A single line plainly too quiet or too loud after that: lift or lower only that clip.

## Then the mix
- Music and effects sit under the voice (music-under-speech skill).
- Delivery targets, unless the person names another:
  - online video (YouTube, Instagram, TikTok): about −14 LUFS integrated;
  - podcasts: about −16 LUFS;
  - broadcast: −23 or −24 LUFS, as the broadcaster asks.
- True peak at −1 dBTP or lower.
- `pm.audio.mixLoudness({ target: -14, maxTruePeakDb: -1 })` measures the rendered mix, adjusts and measures again; its limiter takes the rare transients, and `reached: false` with a note says when the target needs more than the speech can take.

## Check
- `pm.review({ rubric: { loudnessLufs: -14 } })` for loudness and clipping; each join's `audio.levelJumpDb` is the jump as the mix plays it (clip gain included).
- Say what it measured and what it aimed for.
