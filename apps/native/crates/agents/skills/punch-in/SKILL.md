---
name: punch-in
description: Punch in on a talking head across jump cuts (about 110%) and on lines that deserve weight (about 120%), with the eyes a third down.
---

# Punch-ins on a talking head

A good punch-in makes a jump cut read as a new angle and brings the lines that matter closer.

## Where
- **Across a jump cut:** two pieces of the same shot meeting. Step in, and come back out where the thought ends.
- **On emphasis:** a punchline, a key claim, a reveal. Back out when that thought ends.
- Hold each framing at least 2–3 s. A punch-in on every sentence becomes a rhythm the viewer notices.

## How far
- Jump cut: about 110–115%. Emphasis: about 120%.
- Don't go past what the source holds: a 1080p source in a 1080p frame softens past about 120%.
- Eyes about a third down, chin and mouth always in frame, a little more room on the side the speaker looks toward.

## How
- `pm.timeline.tighten` and `pm.reels.make` already hide the jump cuts they make: a punch-in framed on the face (112%), a short dissolve where the head barely moves, or nothing. `punchIn: { scale }` changes the size; `punchIn: false` means none. Pass `shots` so real shot changes aren't treated as jumps.
- After cutting by hand, `pm.punchIn.realternate()` lays alternating punch-ins again (110% unless you pass `scale`).
- On one piece: `pm.properties.set(clip, "scale.x", 115)`, the same for `"scale.y"`, and `"position.x"` / `"position.y"` to place the eyes. Change framing only on a cut, never mid-word.

## Check
- `pm.look.frames` at each framing change: eyes a third down, nothing important cropped, no framing on screen for under about 1 s.
- Walk the pieces in `pm.layers.list()` order: two neighbours from the same media at the same scale are a jump cut still showing.
