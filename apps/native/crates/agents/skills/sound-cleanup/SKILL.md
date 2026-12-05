---
name: sound-cleanup
description: Clean up recorded speech: hiss, hum, room, harsh esses, pops and uneven peaks, with live effects the person can open and adjust.
---

# Clean up the sound

Good: the voice is clear and close, nothing distracts in the pauses, and every word is still there.

## Listen first
- `pm.review()` names what the mix has: noise in the pauses, sibilance, clipping. Fix what it names, not everything.
- Know which clips are voices. Music and effects keep their own sound; never run Voice Enhance on them. Mark each clip's role with `pm.layers.set(id, { audioRole: "dialogue" })` (or `"music"`, `"effects"`): the Audio panel's quick fixes follow it.

## Voices
- Noise, hiss or a busy room: `pm.audio.enhance(clips)` adds Voice Enhance to each clip (amount 70 by default). Raise `amount` only when the noise still distracts; at 100 the pauses go silent and word onsets can thin.
- An echoey room: `pm.audio.enhance(clips, { dereverb: 40 })`. Leave `dereverb` at 0 on a dry room, because it costs words there.
- One step for the usual chain: `pm.audio.presets.apply(clips, "voice-cleanup")` (Voice Enhance, rumble cut, expander, de-esser, limiter). Use `"podcast-voice"` for a close, even, present voice, and `"interview"` for two lavs on one clip.
- Mains hum: add `audio.dehum` (`frequency` 50 or 60, whichever the country's mains is). Clicks: add `audio.declick`. Pops on p and b: add `audio.deplosive`. Harsh esses: add `audio.deesser`.
- Fine adjustments: `pm.audio.effects.on(clip)` lists the chain; `pm.audio.effects.set(fx, { ... })` changes it.

## Music and the master
- A music bed under speech: `pm.audio.presets.apply(music, "music-bed", { duckUnder: voice })`, or the music-under-speech skill.
- The delivery loudness is the even-levels skill's job: `pm.audio.mixLoudness({ target })`.

## Check
- Before and after: `pm.audio.effects.enable(fx, false)`, listen, then turn it back on.
- `pm.review()` again. The noise and sibilance findings should be gone, with no new clipping.
- If a transcript exists, the word count must not drop. If it does, lower `amount` or `dereverb`.
- Say what you added to which clips, and what the review measured before and after.
