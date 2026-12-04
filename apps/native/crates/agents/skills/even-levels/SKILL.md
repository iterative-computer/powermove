---
name: even-levels
description: Every voice at one steady level, nothing jumping out or dropping away, and the finished mix at the loudness the platform expects.
---

# Even out the levels

Good: nobody reaches for the volume.

## Voices first
- Measure each recording with `pm.audio.loudness(clip)`.
- Match recordings to each other, so a cut between microphones or days doesn't change how loud the speaker is: `pm.audio.set(clips, { gain })` once per recording (0.5 is about −6 dB).
- Two or more people on one recording: `pm.audio.evenSpeakers(clips)` brings each voice to one level.
- A single line still too quiet or too loud: lift or lower only that clip.

## Then the mix
- Music and effects sit under the voice (the music-under-speech skill).
- Targets unless the person names another: vertical and social online video about −14 LUFS, landscape video and podcasts about −16 LUFS (what pm.review checks by default), broadcast −23 or −24 LUFS. True peak −1 dBTP or lower.
- `pm.audio.mixLoudness({ target: -14, maxTruePeakDb: -1 })` measures the mix, adjusts and measures again. `reached: false` with a `note` says when the target needs more than the speech can take.

## Check
- `pm.review({ rubric: { loudnessLufs: -14 } })` for loudness and clipping; each join's level jump is in `joins`.
- Say what you measured and what you aimed for.
