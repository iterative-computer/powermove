---
name: reels
description: Turn talking footage into vertical reels or shorts: a hook in the first seconds, one idea, a clean payoff, tight cuts, captions and punch-ins.
---

# Reels and shorts

A good reel is one moment a stranger stops for, follows with no setup and watches to the end. It is a new edit, never the long one squeezed.

## Choose the moment
- Read the whole transcript first. `pm.media.query(asset, pattern)` finds a line by its words.
- 20–60 s unless the person names a length. Never pad a strong 25 s moment.
- **Hook:** in the first 2–3 s the viewer knows why to stay: a claim, a number, a question, a result. No greeting, no "so".
- **One idea**, and it stands alone: no "as I said", no unnamed "this one".
- **Payoff:** end on the answer or the punchline, not on the lead into the next topic.
- Several reels: no overlap, best first.

## Make them
One call makes every reel:
```ts
const reels = await pm.reels.make(asset, [
  { start: 31.2, end: 74.8, name: "Why renders were slow",
    cuts: [{ from: 210, to: 210, kind: "filler", reason: "uh" }] },
], { captions: { replace: { "power move": "Powermove" } } });
```
- Each reel gets its own 9:16 composition. It snaps to whole sentences, cuts the fillers you name and the restarts it finds, paces the pauses like the dialogue pass, hides jump cuts, adds captions and sets the loudness.
- Name word cuts in `cuts`, as in the dialogue pass. `start: { word }` or `end: { word }` pins an edge to a word.
- Act on what comes back: `warnings` (an opening that points back, a start mid-sentence), `extended`, and the `cut` it made with its held cuts. `{ full: true }` returns every range and join.
- One caption look for the set: pass `captions: { style, size }` once. A saved house style wins over the default pop.
- Open the best one last (`pm.compositions.open(id)`), so the user sees it.
- Remove a reel that doesn't work with `pm.compositions.remove(id)`.
- By hand: `pm.compositions.variant({ name, width: 1080, height: 1920 })`, then edit it inside `pm.compositions.with(id, fn)`. After cutting by hand, `pm.punchIn.realternate()` lays the punch-ins again.

## Picture and sound
- Eyes about a third down. Something changes every 2–4 s: a cut, a punch-in, a caption.
- Captions: 1–4 words a cue, big, a little below the middle, clear of the bottom fifth and the right edge.
- Loudness about −14 LUFS, true peak −1 dBTP or lower.

## Check
- Watch the first 3 s as a stranger. If they don't say why to stay, change the opening.
- `pm.review({ listen: true })` on each reel: no cut in a word, no flagged join, and no `caption-fit`, `sentence-start` or `back-reference` finding.
- `pm.look.frames(times, { overlay: "captions" })` at the hook, a punch-in and the last frame: captions inside the safe zone and off the face.
- Reply with one sentence per reel: what it is about, its length, and where it comes from in the source.
