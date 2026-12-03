---
name: punch-in
description: Punch in on a talking head across jump cuts (about 110%) and on lines that deserve weight (about 120%), with the eyes a third down.
---

# Punch-ins on a talking head

Change the framing so a jump cut reads as a new angle and the lines that matter land closer.

## Where
- **Across a jump cut** (two pieces of the same shot meeting): step in so it reads as a new angle. Inside one sentence a mild step is enough; come back out where the thought ends, not at the next cut.
- **On emphasis:** a punchline, a key claim, a reveal, a strong reaction. Back out when that thought ends.
- **After a long removed wait:** give the incoming line the tighter frame, so the cut moves toward the speaker.
- Hold each framing at least 2–3 s. Punching in on every sentence becomes a rhythm the viewer notices.
- A long uncut stretch (over about 15 s) can take a framing change on a beat between sentences.

## How far
- Jump cut: about 110–115% of the wide frame.
- Emphasis: about 120%. Further only for a deliberate close-up.
- Don't enlarge past what the source holds: a 1080p source in a 1080p frame softens past about 120%.

## Where the face sits
- Eyes about a third down from the top, a little more room on the side the speaker looks toward. Chin and mouth always in frame.
- Place the frame from where the face is through the whole piece (look at its first, middle and last frame), so a lean doesn't take it out.

## How
- `pm.timeline.tighten` hides the jump cuts it makes by default, per join: a punch-in framed on the face where the jump shows (112%; `punchIn: { scale, focus }` changes it, `focus` used where no face is found), a 2–4 frame dissolve where the head barely moves, nothing where it doesn't show. Its `joins` say what each join got and why. Pass `shots` so real shot changes aren't treated as jumps; `punchIn: false` when the person wants no punch-ins.
- On any piece: `pm.properties.set(clip, "scale.x", 110)`, the same for `"scale.y"`, and `"position.x"` / `"position.y"` to put the eyes a third down. Change framing only on a cut, never mid-word; punch-ins are cuts, not moves.

## Check
- `pm.look.frames` at each framing change: eyes a third down, nothing cropped that matters, no framing on screen for under about 1 s.
- Walk the cuts in `pm.layers.list()` order: two neighbouring pieces of the same media at the same scale are a jump cut still left without a framing change.
