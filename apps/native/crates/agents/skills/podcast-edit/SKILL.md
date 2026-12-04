---
name: podcast-edit
description: Edit a conversation of two or more speakers: even voices, natural turn-taking, crosstalk handled, and the back-and-forth kept alive.
---

# Podcast and interview edit

Good: it still sounds like a real conversation, only tighter. Every voice sits at one level, and nobody is cut off mid-thought.

## Read
- `pm.media.dialogue(asset, { compact: true })`: with two voices or more each word carries a speaker number. Words said over another voice are marked `overlapped`.
- A word given to the wrong person: `pm.media.assignSpeaker(asset, [from, to], speaker)`.
- Read the whole conversation before cutting. Know who asks and who answers.

## What goes, what stays
- Cut fillers, false starts and dead air as the dialogue pass does, but lighter: one person's thinking pause before an answer is part of the talk.
- Between turns keep about 0.2–0.5 s; a quick reply can be tighter, a considered answer longer.
- Crosstalk: keep a laugh, an "mm-hm" or an interruption that matters. Cut overlap only where both voices are lost. Never cut inside a word one voice says over the other.
- Keep reactions: a laugh or a "wow" carries the chemistry.
- Cut a tangent whole, from its first word back into the thread, never half a story.

## How
- Cuts by word index in one call, as in the dialogue pass: `pm.timeline.tighten(clip, { cuts, deadAir: 0.5 })`.
- Even the voices: `pm.audio.evenSpeakers(clips)`, then `pm.audio.mixLoudness({ target: -16, maxTruePeakDb: -1 })` for audio, or −14 for a video podcast online.
- Several cameras: cut to whoever is speaking, hold each angle at least 2 s, and use a reaction shot where the listener's face says something.
- J and L cuts are not built yet (the split-edits skill).

## Check
- Read `pm.timeline.transcript()`: every question still meets its answer, every turn starts and ends whole.
- `pm.review({ listen: true })`: no clipped or doubled join.
- Report the seconds removed, the cuts by kind, and each speaker's level change.
