---
name: split-edits
description: J and L cuts: the next voice leads into its shot, or a line carries over the listener, so a conversation flows across the cut.
---

# Split edits (J and L cuts)

Not built yet: no call offsets a join's sound from its picture (`pm.timeline.ljCut` is a placeholder). Tell the person, and don't fake one by duplicating clips. This is the taste for when it lands.

## Where it helps
- Between two people talking: the next voice leads into their shot (J), or a line finishes over the listener (L).
- Into a reaction: the line carries on while we see it land.
- Out of b-roll: the speaker's voice comes in under the last of it.

## Where to keep the cut straight
- A jump cut inside one talking head: same shot, same voice, nothing to lead into.
- A hard beat, a punchline or a reveal, where sound and picture changing together is the point.

## How far
- A voice leading in: about 0.25 s (6–8 frames). A line over a reaction: 0.5–1 s.
- Each edge of the moved sound sits in a pause, never inside a word. Use them where they help, not on every join.

## Until it is built
- Put the sound on its own layer (`pm.timeline.separateAudio(clip)`) and trim it with `pm.timeline.trim` to lead or trail the picture. Check with `pm.review()` that no word is cut.
