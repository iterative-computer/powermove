---
name: tighten-pauses
description: Shorten the pauses in a stretch (the selection, or the whole clip) to a natural beat, cutting no words.
---

# Tighten pauses

Only pauses change. Words, takes and fillers stay as they are unless the person also asks for a dialogue pass.

## Scope
- With a selection or an in/out range, touch only pauses inside it.
- Otherwise the whole clip under the playhead, or the one talking clip.

## Numbers
- Cut pauses of about 0.7 s or longer; shorter ones are the speaker's rhythm.
- Leave the beat the delivery needs: about 0.10 s inside a sentence, 0.12–0.18 s between sentences.
- Keep about 0.12 s of air beside the words on each side of a cut, so no consonant or decay is clipped.
- A pause before a reveal, after a joke, or while something appears on screen can stay longer: say which ones you kept and why.

## How
- `pm.media.understand(asset, { dialogue: true })`: its `gaps` say which are quiet. Only a quiet gap is a pause; one with sound holds a word the transcript missed.
- Each quiet gap of 0.7 s or more between word A and word B becomes `{ start: A.end + 0.12, end: B.start - 0.12, kind: "pause", reason }` (narrower when that leaves more than the beat). Pass them all to `pm.timeline.cut(clip, ranges, { words })`: it never cuts into a word, and it is one Undo.
- For a selection, pass only the ranges inside it to `pm.timeline.cut(clip, ranges, { words })`.

## Check
- `pm.review()` finds no cut in a word; its `joins` show the pause left at each join.
- Look at the joins with `pm.look.frames`; a jump cut on a face may want a punch-in (see the punch-in skill), which is a separate request.
- Report the seconds removed and the number of pauses tightened.
