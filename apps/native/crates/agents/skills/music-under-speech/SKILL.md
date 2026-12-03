---
name: music-under-speech
description: Sit music under speech so every word is clear, and let it come back up where nobody speaks.
---

# Music under speech

## Levels
- The bed sits about 18 LU under the voice: `pm.audio.bed(music, { under: 18 })` places it at 0, trims it to the end and fades it.
- While someone speaks it dips a further 8–12 dB: `pm.audio.duck(musicLayer, { depth: 10, attack: 0.3, release: 0.8 })`. A busy track or one with vocals needs more depth; a quiet pad under a calm voice needs less.
- Down over about 0.3 s, finishing as the first word starts; back up over about 0.8 s, so the swell feels like a breath, not a jump.
- If the music pumps up and down in short pauses, lengthen `release` toward 1–1.5 s: it should swell only in pauses of about 2 s or more.
- Where nobody speaks (an intro, a demo, the end), the music plays at its own level.

## Fades
- Fade in about 1 s at the start, out 2–3 s at the end, landing on the last frame.

## Check
- `pm.audio.mixLoudness()` on the result; then the even-levels skill for the delivery target.
- `pm.review()` for clipping.
- Report the depth you used and where the music swells.
