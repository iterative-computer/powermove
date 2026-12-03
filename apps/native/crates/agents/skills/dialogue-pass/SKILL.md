---
name: dialogue-pass
description: First cut of talking footage: take out fillers, false starts, retakes and dead air, and pace what is left like a good dialogue editor.
---

# Dialogue pass

Cuts only. Keep what the speaker meant and the order they said it in. Music, grading, captions, punch-ins and transitions wait for their own request.

## Read first
- `pm.media.dialogue(asset, { compact: true })` is the first read, sized to fit one return: words as `[i, text, start, end]`, sentences as `lines`, and gaps, fillers, restarts and cues by word index. A long clip's words come in pages: read the next with `{ compact: true, cursor: nextCursor }`. `pm.media.words(asset, { dialogue: true, start, end })` reads a span, each tuple with its index first. `pm.media.understand(asset, { dialogue: true })` has the full read: words (with the ones recovered from transcript holes), every gap measured as quiet or as sound no word explains, fillers by word and by sound, retakes with each delivery's level, and abandon cues ("let me start over"). Work from these, never from guessed seconds or silence thresholds. A gap with sound in it is not a pause.
- Read the whole transcript before cutting. A retake can sit a minute after the first try.

## What goes
- **Restarts and retakes.** When a line is started again, cut the first try and keep the last complete one, with any lead-in word the keeper lacks ("so", "and yes"). A restart needn't repeat the words: "these things, that all science…" drops "these things". When a speaker corrects themselves ("wait, actually"), cut the wrong line together with the moment of noticing. Keep a mistake only when it is part of the story. A stumble said in one breath ("that that", "and and", "what I, what I") has no quiet to cut in: name the first saying as the cut and the gate joins it on the repeated word when the two deliveries match on their sound (the range comes back with `sameWord`; the dialogue read's retake groups say which are `capable`). When they don't match it is held with the measurement (`sameWord.r`): leave it, or cut exactly where you choose. Name the first saying as a retake (or kind "restart") and tighten tries the other ways to cut it for you, in order, each through the gate and then by ear: cut the first saying; cut the second's repeat instead and keep the first when the first is clean ("I actually … I read now" → "I actually read now", which keeps "actually"); the whole false start back to where its phrase begins; or the deepest point between the sayings. A way that keeps every word goes first. The range says which won and why the others didn't (`restart`); only when none places safely and sounds clean is the restart held, with each way and its verdict in review (`alternatives`). The dialogue read's retake groups list the same ways in advance (`candidates`), with the same letters. A filler or aside you cut next to a restart stays its own cut, and the restart keeps its ways to cut. Lock words no cut may take with `keep: [wordIdx…]` (on tighten or on a cut). Held cuts stay in the project until you settle (`pm.cuts.apply`) or dismiss (`pm.cuts.dismiss`) them: `pm.cuts.held()` lists them with their options, so you needn't keep tighten's whole return. Listening's verdicts are steady (the same audio gives the same verdict) and a word the speech model hears is not called clipped on the letter fits alone (`unsure`). Where voices overlap the dialogue read marks the words (`overlapped`) and a cut edge there says so (`overlap`); correct who says what with `pm.media.assignSpeaker(asset, [from, to], speaker)`.
- **Stumbles.** In "that that changes", cut the first "that": the join lands where the speaker broke off. Keep doubled words the sentence needs ("checked in in Boston") and repetition used for emphasis.
- **Fillers.** Cut "um", "uh", "er", and "like"/"you know" used as filler, when the line plays better without them. Keep one that carries hesitation the moment needs.
- **Asides and crew talk.** Muttered self-talk, "is it recording?", "let me do that again" go, with the wait around them. A line said to the viewer at full voice stays.
- **Noises between lines.** Breaths, sighs, lip smacks, coughs and throat-clears beside a join go with the gap.

## Pacing (numbers to aim for)
- Inside a sentence: about 0.10 s word to word.
- Between sentences: about 0.12–0.18 s.
- A pause of about 1 s or more with nothing happening is dead air: bring it down to the beat. Keep a longer pause only where it earns it (a beat before a reveal, a laugh, a result appearing on screen).
- The speaker's own short pauses (under about 0.3 s) are how they talk: leave them.
- Leave about 0.05 s of room tone after the last kept word and 0.05 s before the next, so no word is clipped.
- Don't leave a piece under about 1 s stranded between two cuts: it plays as a stutter. Tighten folds one for you (`minPiece: 1`, the default): the pause trim beside it stays out, so the piece joins its neighbour; with no pause to keep and no word worth keeping in it (a stranded "Like"), it goes with the cut beside it (`folded` lists both).
- A breath at a join goes whole or stays whole, never half (`breaths: "take"`, the default; `"keep"` for a slower read).

## How
- One script, one call, by words, not seconds: `pm.timeline.tighten(clip, { cuts, deadAir: 0.3, leave: { withinSentence: 0.10, betweenSentences: 0.15 }, joined: "take" })`. `joined: "take"` cuts a filler said in one breath with the "but", "and" or "so" beside it together with that word, which has no quiet of its own to cut against (`joinedTaken` lists them). It reads the dialogue words itself (the same indices and edges as `dialogue.words`). Each cut names word indices `{ from, to, kind, reason }` (kind: filler, retake, aside); every pause of `deadAir` or more comes down to `leave` on its own (the pacing above), and `pauses: [{ after, leave }]` keeps a beat that earns it. Tighten only cuts; it punches in only when asked (`punchIn`, the punch-in skill).
- Cuts that meet (an aside, then a retake, then a filler) become one join; each keeps its own kind and reason (`parts`).
- A retake: cut the earlier deliveries the dialogue read lists (`fromWord` to the word before the next delivery); the last one plays. A group with `confidence: "low"` is a repeat that may be deliberate (a clarification, emphasis): read the sentence and cut it only if it is a stumble, with `check: "unsure"`.
- When you can't tell a deliberate rephrase from a stumble, cut it with `check: "unsure"` so it lands under Needs review; a taste call gets `check: "creative"`.
- Every cut is recorded for the person's review: they keep it or put it back (`pm.cuts.list()`, `pm.cuts.restore(id)`).
- What tighten couldn't place safely comes back in `review` with each edge's nearest quiet (`edges[].quietNow`, composition time now) and `options`: cut exactly at the lowest point between the words (`now`, with its dB), or take the word the filler runs into too (`cut`, e.g. "but um" when "but" is disposable). Settle each one, or leave it and say so. A cut that still plays a word it named says so (`keptWords`, and whether it sounds at all: a word timed onto its neighbour's quiet tail plays nothing). An option with no clean edge isn't offered: the review says so plainly.
- Read your result as heard: `pm.timeline.transcript()` gives the edit's words in playback order.
- A range in seconds (a sound no word explains) goes through `pm.timeline.cut(clip, ranges, { words })`, described the same way. To take out a stretch exactly and close up, `pm.timeline.rippleDelete({ start, end, kind, reason })`; the composition shortens with it. Don't rebuild cuts from split, remove and move.

## Check
- `pm.review()`: no cut inside a word, no flash frames, the composition ends where the content ends. Its `joins` are every join as heard: the pause across it, a word an edge cuts into, a word played twice. Fix any join with problems.
- Read the transcript of the result: every sentence whole, no stray word, questions still meet their answers.
- `pm.look.frames` at a few joins; listen to any join you doubt.
- Finish with `pm.review({ listen: true })` and fix any clipped or doubled joins: it renders each join, hears it again and says which word sounds clipped, doubled or garbled. Each join's `listen.verdict` is one verdict from every judge (the ear, a second ear, the levels and the words; `judges.agree` says whether they did). Its first frame per heard join is a join card (levels, the edge, the words and what was heard); `pm.look.join(cutId)` draws one for any join. Nudge one cut's edge with `pm.cuts.adjust(id, { outEdge, inEdge, leave })`, or put it at a source time with `outAt`/`inAt` (`snap: "dip"` takes the lowest level within 0.06 s); cuts land on whole frames and `onFrames` says where (no restore and redo); `pm.timeline.toComposition(sourceTime)` and `toSource(time)` map times through the cuts.
- Report: seconds removed, cuts by kind, the longest pause left and why.
