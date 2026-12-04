---
name: b-roll
description: Lay cutaways over talking: each matches what is said, holds long enough to read, and never covers the speaker's key line.
---

# B-roll

Good b-roll shows what the speaker is talking about, right when they say it, and gets out of the way for the lines that need their face.

## Where
- Read the edit first: `pm.timeline.transcript()` gives each word with its composition time.
- Match the words: the cutaway starts on or just before the word it illustrates ("the old warehouse"), never after the point is made.
- Never cover the key line: a punchline, a claim, an emotional beat or the first line of a new thought stays on the speaker's face.
- Good homes: lists, descriptions, places, products, and jump cuts you want to hide.
- Open and close the video on the speaker unless the person asks otherwise.

## How long
- Hold each shot 2–5 s: long enough to read, short enough to keep moving. A run of shots cuts every 1.5–3 s.
- Several cutaways in a row can play over one long sentence. Change shot on a phrase, not mid-word.

## How
- Import and place: `pm.media.add(path, { at })` returns the new `layer`. Keep it above the speaker: `pm.layers.reorder(layer, 0)`.
- Fill the frame: `pm.layers.reframe(layer)`. Trim it: `pm.timeline.trim(layer, { start, end })`. Pick the part of the shot with `pm.timeline.slip(layer, sourceIn)`.
- The speaker's voice carries on: mute the cutaway's own sound with `pm.audio.set(layer, { gain: 0 })`, or keep a little of it (0.1–0.2) for life.
- A straight cut is the default. A short crossfade (`pm.transitions.set(layer, "in", "crossfade", { duration: 0.3 })`) suits a slow, reflective piece.

## Check
- `pm.look.frames` at each cutaway's start and end: it matches the words, nothing important is cropped, and the speaker is back for their key lines.
- `pm.review()`: no flash frames, no cutaway running past the end.
- Report each cutaway: the shot, its time, and the words it covers.
