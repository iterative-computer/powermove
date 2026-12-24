---
name: titles-lower-thirds
description: Name-and-role lower thirds when each speaker first appears, title cards, all inside the safe zone in one consistent style.
---

# Titles and lower thirds

Good: the viewer learns who is speaking the first time they appear, reads it without effort, and every title looks like part of one set.

## Lower thirds
- One per speaker, the first time they speak on camera, about 4–6 s. Again only after a long absence.
- Name on the first line, role or place on the second. Short: "Ana Ruiz" / "Head of Research".
- Find each speaker's first line: the words in `pm.media.dialogue(asset, { compact: true })` carry a speaker number when there are two voices or more; map it to composition time with `pm.timeline.toComposition`.
- Never invent a name. Use the person's brief or what the speaker says ("I'm Ana"). If you can't learn it, say so and leave a clearly marked placeholder.
- Place it while they're talking and on screen, not over a cutaway, and not over their key line's first word.

## Title cards
- An opening title, chapter cards or an end card: `kind: "center"` for a full card, `"top"` for a heading over picture. 2–4 s, on a pause or over b-roll, never over speech that needs the face.

## How
- `pm.text.title("Ana Ruiz", { kind: "lowerThird", subtitle: "Head of Research", at, duration: 5 })` builds the name and the second line, rising in and out inside the safe margins. It sits straight on the picture with a soft shadow; pass `plate` (a colour) over a busy one.
- `kind: "center"` is large and sets on two lines when it needs them. To put it behind the speaker: `pm.media.cutout(clip, { behind: text })`.
- By default, put each new title in its own named Agent Group with `pm.layers.agentGroup`. Include the returned `text` layer and any non-null `subtitle`, `bar` and `plate`. Expose the text fields (`c.text`) and the accent and plate colours (`c.color`) so the person can edit them directly.
- One style for the set: the same `font`, `color` and `accent` on every title. Take them from the footage or the brand; otherwise keep the defaults.
- Look at the footage first. If it already has a name banner or burnt-in text there, don't stack another: say so, or move yours clear.

## Check
- `pm.look.frames(times, { overlay: "safe" })` at each title: inside the safe zone, off the face, readable over the picture.
- With captions on, use `{ overlay: "captions" }`: a lower third and a caption never overlap. Move one if they do.
- Report each title: the words, its time and why it is there.
