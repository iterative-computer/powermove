---
name: add-captions
description: Caption the words that are still in the edit, timed to them, in short readable lines inside the safe zone.
---

# Add captions

A viewer with the sound off follows every line without rereading.

## Timing
- Caption the kept words only, timed to them: generate after the cut, never before. `pm.captions.generate([], { fromEdit: true, style })` builds the cues from the words the edit plays (the dialogue read's kept words, as pm.timeline.transcript reads them), with `replace` for mishearings; `pm.captions.generate(clips, { style })` transcribes the clips instead.
- A cue appears with its first word and stays at least until its last word ends; hold it a little longer when it would otherwise flash (under about 0.7 s).
- No cue spans a cut that removed words.

## Wording
- Write what is said. Fix what the transcript misheard, above all names, products and numbers: `replace: { "heard": "said" }` when generating, `pm.captions.edit` for one cue (the fix is remembered for the next generate: `pm.captions.corrections()`). A name is spelled one way throughout. Leave the speaker's grammar alone.
- A filler the edit kept can stay out of the caption.
- Break at phrase ends, never between a name's parts, a number and its unit, or an article and its noun.

## Size and reading speed
- Landscape: one or two lines of about 32–42 characters, at most about 15 characters a second.
- Vertical (reels): 1–4 words at a time (`maxWords`), big and bold, the spoken word highlighted when the style allows.

## Placement and style
- Inside the title-safe area. Landscape: lower third, clear of faces and on-screen text. Vertical 9:16: a little below the middle, clear of the bottom fifth and the right edge.
- Use the style the person or the project already has. Otherwise one plain sans-serif, high contrast, with an outline or a dark box over bright or busy picture. `pm.presets.list("caption")` lists the styles.
- One style for the whole video.

## Check
- `pm.captions.cues(layer)` against the transcript: every kept sentence captioned, nothing removed captioned.
- Check placement on a frame: the whole caption block inside the safe zone above, off faces. Every word must fit the width with its highlight: generate shrinks the captions until it does (`fit`), `pm.captions.fit(layer)` checks a layer and review reports caption-fit.
- `pm.look.frames` at three cues: spelling, wrapping, what they sit over.
