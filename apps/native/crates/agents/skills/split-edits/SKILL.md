---
name: split-edits
description: J and L cuts: the next voice leads into its shot, or a line carries over the listener, so a conversation flows across the cut.
---

# Split edits (J and L cuts)

Not built yet in Powermove: there is no call that offsets a join's sound from its picture (`pm.timeline.ljCut` is a placeholder). Tell the person so, and don't fake one by duplicating clips. What follows is the taste for when it lands.

## Where it helps
- Between two people talking, or two angles of an interview: the next speaker's voice leads into their shot (J), or a line finishes over the listener's face (L).
- Into a reaction: the line carries on while we see it land.
- Into a new scene: its sound arrives a moment early.
- Out of B-roll back to the speaker: their voice comes in under the last of the B-roll.

## Where to keep the cut straight
- A jump cut inside one person's talking head: same shot, same voice, nothing to lead into.
- A cut on a hard beat, a punchline or a reveal, where sound and picture changing together is the point.
- Where the moved sound would bring back words or noise a cut removed.

## How far
- A voice leading in: about 0.25 s (6–8 frames).
- A line carried over a reaction: 0.5–1 s, as long as the reaction needs.
- Each edge of the moved sound sits in a pause between words, never inside one.
- Use them where they help: a whole edit of split joins blurs every change of shot.

## Until it is built
- Audio on its own layer (`pm.timeline.separateAudio(clip)`) can be trimmed with `pm.timeline.trim` to lead or trail the picture by hand; check with `pm.review()` that no word is cut.
