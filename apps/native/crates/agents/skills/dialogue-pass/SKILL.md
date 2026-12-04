---
name: dialogue-pass
description: First cut of talking footage: take out fillers, false starts, retakes and dead air, and pace what is left like a good dialogue editor.
---

# Dialogue pass

Good looks like this: the speaker's meaning and order are kept, every sentence is whole, no word is clipped, and each join sounds and looks like a person cut it. Music, grading and captions wait for their own request.

## Rough cut
For a dead-space rough cut ("cut out the dead space", nothing else), make one call: `pm.timeline.roughCut(clip)`. It brings every pause of 0.5 s or more down to the natural air at the words, keeps programme whole, leaves plain cuts and hears only the joins near speech. Check the result's summary and you're done. No review frames, and no export unless the person asks. Fillers and restarts are the full pass below.

## Read
- Start with `pm.media.dialogue(asset, { compact: true })`. It gives words as `[i, text, start, end]`, sentences as `lines`, and `gaps`, `fillers` and `restarts` by word index. A long clip comes in pages: pass `cursor: nextCursor`.
- Read the whole transcript before you cut. A retake can come a minute after the first try.
- Cut by word index, never by guessed seconds.

## What goes
- **Restarts and retakes.** Cut the earlier tries and keep the last complete one, with any lead-in word it lacks. A self-correction ("wait, actually") goes with the wrong line. Keep a mistake that is part of the story.
- **Stumbles.** In "that that changes", cut the first "that". Keep doubles the sentence needs ("checked in in Boston") and repetition for emphasis.
- **Fillers.** Cut "um", "uh", "er", and "like" or "you know" used as filler. Keep one only when the hesitation carries the moment. The read also lists hesitations the transcript missed: cut those indices too.
- **Asides and crew talk.** "Is it recording?", "let me do that again" and muttered self-talk go, with the wait around them.
- **Noises at a join.** Breaths, sighs, lip smacks and coughs go with the gap.
- **Unsure?** A repeat that may be deliberate gets `check: "unsure"`, so it lands in review. A taste call gets `check: "creative"`.

## Pacing
- About 0.10 s inside a sentence and 0.12–0.18 s between sentences. Leave more after a line that lands, and a breath before a new thought.
- A pause of about 1 s with nothing happening is dead air. Keep a longer one only where it earns it: a reveal, a laugh.
- Pauses under about 0.3 s are how the speaker talks. Leave them.
- Music, title cards, cutaways and fades are programme, not dead air. Tighten keeps them whole.

## How
One call, by word index:
```ts
const r = await pm.timeline.tighten(clip, {
  cuts: [
    { from: 12, to: 12, kind: "filler", reason: "um" },
    { from: 40, to: 52, kind: "retake", reason: "restarted the line" },
  ],
  deadAir: 0.3, joined: "take",
});
```
- Each cut names `from` and `to` (inclusive), a `kind` (filler, retake, aside) and a one-line `reason`. A retake gets other ways to cut tried for you.
- Pass `deadAir: 0.3` so every pause between thoughts is paced; on its own, tighten trims only pauses of 1 s or more. The natural `rhythm` follows the speaker's own pauses. Pass `leave` only for a deliberately even read.
- `pauses: [{ after, leave }]` keeps a beat that earns it. `keep` locks words no cut may take.
- Tighten hides each jump cut (a punch-in on the face, a short dissolve, or nothing) and evens level steps at the joins. `punchIn: false` means no punch-ins; `jumpCuts: false` means plain cuts. Tell the person what each join got (`joins`).
- A cut tighten can't place cleanly is held, with options. List them with `pm.cuts.held()`. Settle one with `pm.cuts.apply(option)`, all with `pm.cuts.settle()`, or leave one as it plays with `pm.cuts.dismiss(id)`.
- A sound no word explains is cut in seconds: `pm.timeline.cut(clip, ranges)`. Never rebuild cuts from split, remove and move.

## Check
- Read `pm.timeline.transcript()`: every sentence whole, no stray word, every question still meets its answer.
- Run `pm.review({ listen: true })`: no cut inside a word, no clipped or doubled join, no flash frame.
- Fix a join with `pm.cuts.adjust(id, { outEdge, inEdge, leave })`, then `pm.review({ joins: [id] })` hears just that join again.
- `pm.look.join(id)` draws one join. Look at a few with `pm.look.frames`.
- The person can put any cut back: `pm.cuts.list()`, `pm.cuts.restore(id)`.
- Report the seconds removed, the cuts by kind, and the longest pause left and why.
