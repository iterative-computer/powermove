---
name: music-under-speech
description: Sit music under speech so every word is clear, and let it come back up where nobody speaks.
---

# Music under speech

Good: every word is clear, and the music breathes back up where nobody speaks.

## How
- Lay the bed about 18 LU under the voice: `pm.audio.bed(music, { under: 18 })` places it at 0, trims it to the end and fades it (1.5 s in, 2.5 s out unless you pass `fadeIn` and `fadeOut`).
- Dip it a further 8–12 dB under speech: `pm.audio.duck(musicLayer, { depth: 10, attack: 0.3, release: 0.8 })`. A busy track or one with vocals needs more depth; a quiet pad under a calm voice needs less.
- If the music pumps in short pauses, lengthen `release` toward 1–1.5 s: it should swell only in pauses of about 2 s or more.
- Where nobody speaks (an intro, a demo, the end), the music plays at its own level.

## Check
- `pm.audio.mixLoudness()` on the result, then the even-levels skill for the delivery target.
- `pm.review()` for clipping.
- Report the depth you used and where the music swells.
