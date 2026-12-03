---
name: reels
description: Turn talking footage into vertical reels or shorts: a hook in the first seconds, one idea, a clean payoff, tight cuts, captions and punch-ins.
---

# Reels and shorts

A reel is one moment a stranger stops for, follows with no setup and watches to the end. It is a new edit, never the long one squeezed.

## Length and shape
- 20–60 s unless the person names a length; never pad a strong 25 s moment to reach a number.
- 9:16 in its own composition per reel, so the source edit stays as it was: `pm.compositions.variant({ name, width: 1080, height: 1920 })` reframes a copy, and `pm.compositions.with(id, fn)` edits it.
- Asked for several: pick moments that don't overlap, best first.

## Choosing the moment
- Read the whole transcript first.
- **Hook:** within 2–3 s the viewer knows why to stay: a bold claim, a number, a question, a result. No greeting, no "so", no "in this video".
- **One idea**, start to finish. A second topic is a second reel.
- **Standalone:** no "as I said", no unnamed "this one".
- **Payoff:** end on the answer, the punchline or the result, never on the line that leads into the next topic.
- Snap each range to whole sentences: `pm.media.snapToSentences([start, end], words)`, and `pm.media.sentences(words)` to see where sentences are.

## Cutting
- Tighter than the long edit: every filler, restart, aside and breath goes; pauses inside the reel come down to about 0.05–0.10 s; keep a beat only before a reveal.
- `pm.timeline.tighten(clip, { transcript, minPause: 0.4, pad: 0.08, remove })` on each reel's clip.
- Every kept word plays whole: tight never means a clipped word.

## Picture
- The variant fills 9:16 (`pm.layers.reframe` on a clip placed later); then place the face: eyes about a third down.
- Punch-ins across jump cuts (the punch-in skill): alternate about 100% and 110–115%, tighter on the hook and the punchline. `tighten` does this with `punchIn`.
- Something should change every 2–4 s: a cut, a punch-in, a caption, a graphic.

## Captions
- The add-captions skill, with these changes: 1–4 words at a time, big and bold, a little below the middle, clear of the bottom fifth and the right edge (the apps' buttons sit there).

## Check
- Watch the first 3 s as a stranger: if they don't say why to stay, change the opening.
- `pm.review()`: no cut in a word, jump cuts flagged, captions inside the safe zone.
- `pm.look.frames` at the hook, each punch-in and the last frame.
- Reply: one sentence per reel on what it is about, its length, and where it comes from in the source.
