# Editing eval scorer

`score.py` measures whether an agent's edit of a talking clip is watchable, from the saved project, a reference
transcript of the clip and the clip's audio. Standard library only (audio is decoded with `ffmpeg`).

```sh
python3 score.py <project.pmv | document.json | checkpoint-N.json> --reference <ref.json> --audio <clip> \
  [--comp NAME]... [--scope full|span] [--run-log calls.jsonl] [--wall S] \
  [--label L --model M --prompt P --commit C --scoreboard board.md] [--out result.json]
python3 -m unittest discover -s apps/native/tools/editing-eval
```

A kernel checkpoint is brought up to date with the journal beside it. Without `--comp`, every composition that plays
the clip is scored, except one that plays the whole clip untouched (the source a set of reels was cut from). `--scope`
is `full` for one composition (the whole clip is judged) and `span` for several (each reel is judged on the part of
the clip it covers).

## Reference format

References hold a person's words, so they live outside the repository.

```json
{ "media": { "name": "clip.mov", "duration": 75.08 },
  "words": [{ "text": "okay", "start": 0.88, "end": 1.12 }],
  "sentenceEnds": [10, 29],
  "marks": [{ "kind": "filler|restart|offscript|soft", "from": 1, "to": 1, "note": "…" }] }
```

`from`/`to` are word indices. `filler`: um, uh. `restart`: an attempt abandoned and said again. `offscript`: setup and
production talk. `soft`: optional trims, never scored.

## What it measures (per composition, and totalled)

| Figure | Rule |
|---|---|
| restarts left / offscript left | a marked span of which 2+ words play (1 for a span of 1–2 words) |
| filler recall | marked fillers the edit no longer plays, over the fillers in scope |
| edge in word | a piece edge (not the clip's own start or end) where the sound goes on across the cut: the quietest 10 ms frame within 25 ms on each side is within 12 dB of the clip's typical speech level, with a word within 60 ms; without audio, an edge 30 ms inside a word's transcript span. A sounding edge is not counted when it sits on a phone boundary between a word the edit removes and a kept word it leaves whole: the sound's brightness (difference energy over energy) changes 4× or more within 30 ms on the kept side, at the kept word's onset (end), within 15 ms of its transcript time. These are listed in `edgeDetail.atPhoneBoundary` (w231: "uh" run straight into "sometimes" on IMG_6254) |
| dead air over 1 s | a stretch of the composition over 1 s with no word playing, including before the first and after the last word |
| broken sentence | a sentence of which some unmarked words play but not its last one (`missingStart`: not its first) |
| pacing | the gap at every join and every kept pause of 0.15 s or more, inside a sentence and between sentences: median, p10, p90 and the share within the goal (0.06–0.14 s and 0.12–0.18 s). With the clip's audio, each gap is the shorter of the words' gap and the pause heard (the longest stretch near silence between the two words' middles, through the pieces that play it), so reference times that run short of the voice don't read as loose (`by`: sound or words) |
| doubled at join | the same word either side of a cut |
| captions | cue start against the first word it shows (median, p90, max), words outside their cue, captioned words the edit does not play, played words with no caption, and caption blocks outside the safe zone (12–75 % of the height and 6 % side margins on a vertical frame, 10 % title-safe otherwise) |
| cuts, removed, shortest | joins that skip source time, seconds of the scope not played, shortest piece |
| run | failed tool calls, script calls and wall time from the eval host's call log |

Word bounds used for pauses and dead air are moved to where the audio actually falls to near silence (transcript ends
often come early). Every count is a flag from the transcript and the audio, to listen to: references are as good as
their word timings.

## Captions in the rendered file

When a composition has a rendered MP4 (`--watch <file or folder>`, default `watch/` beside the project; matched by
duration and name), its captions are measured from the file: `captionread.swift` reads each cue back with Vision at a
frame where its words have appeared (`inFile`: cues seen, missing), and the frames around its start give when it first
shows, which the caption sync figures then use (`measuredFrom: "file"`). Under 90 % of the cues in the file fails
`watchable` (`captions-missing-in-file`). `--no-video` measures the project only.

## Natural (reported, not gating)

Correct is the floor; `natural` says whether the edit looks and sounds like a person made it. It needs the clip's
picture track for jump cuts: `swift frametrack.swift <clip> <clip>.frames.json` once per clip (faces from Vision and a
24×24 luma thumbnail per frame; keep it beside the reference), then `--frames <clip>.frames.json` (or `media.frames` in
the reference).

| Figure | Rule |
|---|---|
| jump cuts / visible | a join where the faces jump (each face's nearest face after the cut moved 0.05 of its width, or changed size), the picture slides 1/24 of the frame, or its 8×8 grid changes by 0.02; visible unless the framing changes there (scale or position 2%), a transition spans it, or other media plays over it (a cutaway). A wholesale change (grid ≥ 0.15) is a shot change, not a jump |
| rhythm | the coefficient of variation of the edit's pauses (≥ 0.05 s, or any gap at a join) against the speaker's own fluent pauses (between unmarked words, 0.05–1 s), inside and between sentences: `variety` 1 is as varied as the speaker, 0 is one length everywhere; `atJoins.sameLength` the share of join pauses within 10 ms of their median; `shape` the rank correlation of trimmed pauses with the pauses they came from (1 keeps the speaker's shape) |
| sound steps | per join: `room` the 40 ms of air either side differs by 6 dB (when the louder is 6 dB over the floor), `tone` that air's brightness differs by 6 dB, `level` the voice within 1.5 s either side differs by 6 dB. A transition across the join bridges room and tone |
| shortest shot | the shortest run between visible picture changes (a framing change, a visible jump, a shot change); `shotsUnder1s` |

Calibrated on rounds 6–8 (lanes/w236): the jump thresholds by eye on frame pairs at those rounds' joins (a 0.06 face
move with a hand coming up reads as a jump on the walking interview; a 1 px slide of the ceiling light shows); every
round-6–8 cleanup leaves 3 visible jumps on IMG_6254 (the largest at 15.6 s), Opus's alternating punch-ins hide every
reel jump but leave shots of 0.6–0.9 s.
