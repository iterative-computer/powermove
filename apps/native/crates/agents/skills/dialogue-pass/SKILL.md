---
name: dialogue-pass
description: First cut of talking footage: take out fillers, false starts, retakes and dead air, and pace what is left like a good dialogue editor.
---

# Dialogue pass

Cuts only. Keep what the speaker meant and the order they said it in. Music, grading, captions, punch-ins and transitions wait for their own request.

## Read first
- `pm.media.understand()` on the clip: words with times, silences, shots. Work from the words, never from guessed seconds.
- Read the whole transcript before cutting. A retake can sit a minute after the first try.

## What goes
- **Restarts and retakes.** When a line is started again, cut the first try and keep the last complete one, with any lead-in word the keeper lacks ("so", "and yes"). A restart needn't repeat the words: "these things, that all science…" drops "these things". When a speaker corrects themselves ("wait, actually"), cut the wrong line together with the moment of noticing. Keep a mistake only when it is part of the story.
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
- Don't leave a piece under about 1 s stranded between two cuts: it plays as a stutter. Fold it into one cut or keep more around it.

## How
- Cut with the words in one script: collect the ranges you chose (fillers, restarts, asides, and each long pause minus the beat you leave) and pass them to `pm.timeline.cut(clip, ranges, { words })` with the transcript's words, so no word is cut into. One cut is one Undo.
- For a pause from word A's end to word B's start, cut `[A.end + 0.05, B.start - 0.05]` inside a sentence, a little less between sentences, so the beat left matches the numbers above.
- Every cut has a kind (filler, restart, retake, aside, pause) and a reason in your reply, so the person can find and restore it.
- When you can't tell a deliberate rephrase from a stumble, leave it and say so.

## Check
- `pm.review()`: no cut inside a word, no flash frames, the composition ends where the content ends.
- Read the transcript of the result: every sentence whole, no stray word, questions still meet their answers.
- `pm.look.frames` at a few joins; listen to any join you doubt.
- Report: seconds removed, cuts by kind, the longest pause left and why.
