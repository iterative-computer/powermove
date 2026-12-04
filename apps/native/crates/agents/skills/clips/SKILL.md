---
name: clips
description: Find the most clippable moments in a finished video and make each its own captioned clip, leaving the finished edit untouched.
---

# Clips from a finished video

Good: a few strong moments, each a clip a stranger follows with no setup, and the finished edit untouched.

## Leave the source alone
- Never trim or reframe the finished composition. Each clip is its own copy: `pm.compositions.variant({ name })` (with `width` and `height` for another shape), cut down inside `pm.compositions.with(id, fn)`.
- Name it so it reads in a list: "Clip 1 – Why the render was slow".

## Choose
- 3–5 clips unless asked; two strong ones beat five weak ones. 15–90 s each, usually 25–60 s. No overlap.
- Read the whole transcript first, then rank by energy (a laugh, a strong opinion, a story), surprise (a number, a result), and quotable lines.
- Each opens on its strongest line with no greeting and ends on the answer or the punchline.
- Snap each range to whole sentences: `pm.media.snapToSentences([start, end], words)`.

## Each clip
- Keep the moment's own cuts, graphics, grade and mix. Cut only dead air and fillers inside it.
- Burn in captions (the add-captions skill), and don't double a caption layer the source already has.
- Same shape as the source unless asked for 9:16, 1:1 or 4:5; then frame it as the reels skill does.

## Check
- `pm.review()` on each clip: no cut in a word, first word clean, last word decays naturally.
- `pm.look.frames` on each clip's first and last frame and one caption.
- Reply in a sentence per clip.
