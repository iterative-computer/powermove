---
name: add-captions
description: Caption the words still in the edit, timed to them, in a look that fits the video (a saved house style always wins), inside the safe zone.
---

# Add captions

Good captions let a viewer with the sound off follow every line without rereading, in a look that suits the video.

## Choose the look
1. A saved house style always wins. `pm.presets.saved()` says whether there is one; generate uses it when you pass no `style`.
2. A look the person names comes next.
3. Otherwise, read the request and the footage:
   - social or vertical (reels, shorts): `pop` or `spotlight`;
   - film, documentary, brand or landscape storytelling: `cinematic`, `documentary`, `classic` or `whisper`;
   - busy, bright picture: `boxed`.

`pm.presets.list("caption")` describes each look. Use one look for the whole video. When the person says "always caption like this", save it: `pm.presets.save("caption", style, { scope: "project" })`, or leave out `scope` to save it for all their projects.

## Make them
- Caption after the cut, never before: `pm.captions.generate([], { fromEdit: true, style })` captions the words the edit plays.
- Fix mishearings in the same call with `replace: { "heard": "said" }`, above all names, products and numbers. Spell a name one way throughout. Leave the speaker's grammar alone.
- Vertical: 1–4 words a cue (`maxWords`). Landscape: one or two lines.
- `cinematic` fades each cue in and out; `fade` sets the length.

## Check
- `pm.captions.cues(layer)` against `pm.timeline.transcript()`: every kept sentence captioned, nothing cut captioned.
- `pm.look.frames(times, { overlay: "captions" })` at three cues: spelling, line breaks, inside the safe zone, off faces and on-screen text.
- `pm.captions.edit` fixes one cue, and the spelling is remembered for the next generate.
