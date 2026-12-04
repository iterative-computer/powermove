---
name: tighten-pauses
description: Shorten the pauses in a stretch (the selection, or the whole clip) to a natural beat, cutting no words.
---

# Tighten pauses

Good: only the pauses change. Words, takes and fillers stay unless the person also asks for a dialogue pass.

## Scope
- A selection or an in/out range: only the pauses inside it.
- Otherwise the clip under the playhead, or the one talking clip.

## Numbers
- Shorten pauses of about 0.7 s or more. Shorter ones are the speaker's rhythm.
- What's left: about 0.10 s inside a sentence, 0.12–0.18 s between sentences.
- A pause before a reveal, after a joke, or while something appears on screen can stay longer. Say which ones you kept and why.

## How
- The whole clip: `pm.timeline.tighten(clip, { deadAir: 0.7 })`. Every edge lands on measured quiet, the natural `rhythm` keeps the speaker's shape, and music, cards and cutaways stay whole.
- A selection: find its words with `pm.media.dialogue(asset, { compact: true })`, then name only those pauses: `pauses: [{ after: wordIndex, leave: 0.15 }]` with `deadAir: false`.
- A jump cut on a face may want a punch-in (the punch-in skill). Tighten adds them unless you pass `punchIn: false`.

## Check
- `pm.review()`: no cut in a word; its `joins` show the pause left at each join.
- Report the seconds removed and the number of pauses tightened.
