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
- `pm.media.dialogue(asset, { compact: true })`: its `gaps` say which are quiet. A quiet gap is a pause. One with sound holds a word the transcript missed, or the programme: music, a title card, a cutaway or a fade (`pm.media.structure(asset)`), which tighten keeps whole by default (`protected`), trimming only the dead air beside it.
- `pm.timeline.tighten(clip, { transcript: { words: dialogue.words }, deadAir: 0.7, leave: { withinSentence: 0.10, betweenSentences: 0.15 } })`: only pauses change, every edge lands on measured quiet, one Undo.
- For a selection, name only its pauses: `pauses: [{ after: wordIndex, leave }]` for the words inside it, with `deadAir: false`.

## Check
- `pm.review()` finds no cut in a word; its `joins` show the pause left at each join.
- Look at the joins with `pm.look.frames`; a jump cut on a face may want a punch-in (see the punch-in skill), which is a separate request.
- Report the seconds removed and the number of pauses tightened.
