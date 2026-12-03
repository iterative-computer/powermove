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
- Once the moments are chosen, `pm.reels.make(asset, [{ start, end, name, cuts }], { captions: { replace } })` makes every reel in one call: its own 9:16 composition on whole sentences, filled, tightened with the word cuts you name, captioned and levelled. It returns what it cut (`cut.ranges`, `cut.review`), how it moved the range (`snapped`), a cut it widened so a sentence's first word doesn't play alone (`extended`), `warnings` (an opening that points back, "like I said"; a start partway into a long sentence) and the pace as it plays (`pacing`, with a `note` when looser than the bands): act on each. It also cuts the read's false starts no cut names ("that that", a stumble: `restarts`; `restarts: false` keeps them), settles its own held cuts where an option needs no choice of words, each heard clean (`settled`; what still holds is `held`, with what was tried), says what listening put back (`putBack`), and keeps a reel's pace (`paceCapped`). Captions lock in the clear stretch between the faces and the inset read across each reel (one band for the set, or one per reel when the framing differs); where no stretch clears them all, they keep the lower band clear for most of the reel (`captions.lowerBand`). It ends by reviewing each reel with listening: what it could fix itself is in `fixed` (punch-ins laid again over a jump cut, an edge moved off a clipped or left word and heard clean), and what is left is in `review` (`findings`, and `tried` for a fix that didn't hear clean): start from those, they are what `pm.review({ listen: true })` finds. A range can start or end at a word, `start: { word }` / `end: { word }` (a word index from the dialogue read), and the sentence snap keeps that edge. The result is compact; `{ full: true }` returns every range and join. Leave the tighten pacing at its defaults unless the person asks for a slower read. Check each reel as below; `pm.compositions.remove(id)` drops one that doesn't work.

## Choosing the moment
- Read the whole transcript first.
- **Hook:** within 2–3 s the viewer knows why to stay: a bold claim, a number, a question, a result. No greeting, no "so", no "in this video".
- **One idea**, start to finish. A second topic is a second reel.
- **Standalone:** no "as I said", no unnamed "this one".
- **Payoff:** end on the answer, the punchline or the result, never on the line that leads into the next topic.
- Whole sentences: reels.make starts each range on its sentence (when that is within 4 s) and ends it on a sentence's end, never on the next sentence's "So". `pm.media.snapToSentences([start, end], words)` does the same for any range; `pm.media.query(clip, pattern)` finds a line by its words.

## Cutting
- Tighter than the long edit: every filler, restart, aside and breath goes; pauses inside the reel come down to about 0.05–0.10 s; keep a beat only before a reveal.
- The dialogue pass's pacing: about 0.10 s inside a sentence and 0.12–0.18 s between, varied with the speech (more after a line that lands, less mid-thought). reels.make tightens every pause of 0.2 s or more that way by default and hides each jump cut per join (a punch-in on the face, a short dissolve, or nothing: `cut.joins`); by hand, `pm.timeline.tighten(clip, { cuts, deadAir: 0.2, minPiece: 0.6 })`, with the fillers and retakes from `pm.media.dialogue(asset, { compact: true })` as word cuts. A held cut is settled with `pm.cuts.apply(review[i].options[k])`; a filler said in one breath with the next word, with no quiet or dip between (a noisy room), gets an option cut where the sound turns between them, crossfaded, that apply keeps only when both ears hear the kept word whole (`twoEars`); when none hears clean, keep the filler: an honest hold beats a clipped word; held cuts stay in the project until settled or dismissed, so read them back any time with `pm.cuts.held(composition)` (each with its options) and leave one as it plays with `pm.cuts.dismiss(id)`; after re-cutting by hand, `pm.punchIn.realternate()` lays the punch-ins again; check caption placement with `pm.look.frames(times, { overlay: "captions" })`.
- Every kept word plays whole: tight never means a clipped word.

## Picture
- The variant fills 9:16 (`pm.layers.reframe` on a clip placed later); then place the face: eyes about a third down.
- Punch-ins across jump cuts (the punch-in skill): alternate about 100% and 110–115%, tighter on the hook and the punchline.
- Something should change every 2–4 s: a cut, a punch-in, a caption, a graphic.

## Captions
- The add-captions skill, with these changes: 1–4 words at a time (`pm.captions.generate([], { fromEdit: true, style: "pop", maxWords: 3 })`, after the cuts), big and bold, a little below the middle, clear of the bottom fifth and the right edge (the apps' buttons sit there).
- One caption style, size and band for the whole set: reels.make picks the smallest size every reel fits at and one band that clears every reel's face and insets (`captions.shared`); pass `captions: { style, size }` once for the set rather than restyling reels one by one.
- Captions place themselves below the speaker's face and clear of a picture-in-picture inset, inside the safe zone (above the face when there is no room below), and shrink until the longest word fits the frame with its highlight: the result's `placed`, `band` and `fit` say how. Check it on a frame: `pm.look.frames(times, { overlay: "captions" })`. No cue runs across a cut.
- Fix misheard names and words in the same call: `replace: { "heard": "said" }`. A cue you correct with `pm.captions.edit` is remembered for the next reel (`pm.captions.corrections()`), and a name is spelled one way throughout.

## Sound
- Two voices (an interview): `pm.audio.evenSpeakers(clips)`, then `pm.audio.mixLoudness({ target: -14, maxTruePeakDb: -1 })`.

## Check
- Watch the first 3 s as a stranger: if they don't say why to stay, change the opening.
- `pm.review()`: no cut in a word, no flash frames, no join with problems in `joins`, no caption-fit finding, no `sentence-start` (a sentence's first word left playing before a cut or the end: cut it with the rest) and no `back-reference` opening; captions inside the safe zone on a frame. `pm.review({ listen: true })` hears every join (compact: only the flagged ones listed), and `pm.review({ joins: [cutId] })` re-hears just the ones you changed (a join is heard on its own two pieces, so an edit elsewhere doesn't change its verdict); a breath-cut join says where the breath is and the edge move that takes it whole (`breath.edge`, for pm.cuts.adjust); each heard-join finding's first frame is a join card, and `pm.look.join(cutId)` draws one for any join: the levels, the cut and the words heard there.
- `pm.look.frames` at the hook, each punch-in and the last frame.
- Reply: one sentence per reel on what it is about, its length, and where it comes from in the source.
