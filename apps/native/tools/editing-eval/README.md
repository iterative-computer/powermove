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
| pacing | the gap at every join and every kept pause of 0.15 s or more, inside a sentence and between sentences: median, p10, p90 and the share within the goal (0.06–0.14 s and 0.12–0.18 s) |
| doubled at join | the same word either side of a cut |
| captions | cue start against the first word it shows (median, p90, max), words outside their cue, captioned words the edit does not play, played words with no caption, and caption blocks outside the safe zone (12–75 % of the height and 6 % side margins on a vertical frame, 10 % title-safe otherwise) |
| cuts, removed, shortest | joins that skip source time, seconds of the scope not played, shortest piece |
| run | failed tool calls, script calls and wall time from the eval host's call log |

Word bounds used for pauses and dead air are moved to where the audio actually falls to near silence (transcript ends
often come early). Every count is a flag from the transcript and the audio, to listen to: references are as good as
their word timings.
