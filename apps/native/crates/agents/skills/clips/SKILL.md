---
name: clips
description: Find the most clippable moments in a finished video and make each its own captioned clip, leaving the finished edit untouched.
---

# Clips from a finished video

## Leave the source alone
- Never trim or reframe the finished composition. Each clip is its own composition: `pm.compositions.variant({ name })` copies the edit (with `width`/`height` for another shape), and `pm.compositions.with(id, fn)` cuts it down to the moment. Name it so it reads in a list: "Clip 1 – Why the render was slow".

## How many and how long
- 3–5 clips by default, or the number asked for. Two strong ones beat five weak ones.
- 15–90 s each, usually 25–60 s. Past about 90 s a moment is usually two clips.
- No two clips overlap in the source.

## What makes a moment clippable
Read the whole transcript first, then rank:
- **Energy:** a laugh, a strong opinion, a vivid story, a sharp analogy.
- **Surprise:** a number, a result, a myth broken, a mistake and its fix.
- **Quotable:** a line people would send to a friend.
- **Clean hook:** it can open on its strongest line with no greeting, no "so", no "yeah" that answers something unseen.
- **Clean payoff:** it ends on the answer or the punchline.
- **Standalone:** a stranger follows it with no setup.

Start each on the first word of a sentence and end it on the last word of one (a sentence ends at . ? ! or a pause of 0.7 s or more), with about 0.12 s of air either side.

## Each clip
- Keep the moment's own cuts, graphics, grade and mix; keep its rhythm, cutting only dead air and fillers inside it.
- Captions burned in (add-captions skill): no doubled caption layer from the source.
- Same shape as the source unless asked for 9:16, 1:1 or 4:5; then follow the reels skill's framing.

## Check
- First word starts clean, last word decays naturally: `pm.review()` finds no cut in a word.
- `pm.look.frames` on each clip's first and last frame and one caption.
- Reply in a sentence what you found; each clip's name says what it is.
