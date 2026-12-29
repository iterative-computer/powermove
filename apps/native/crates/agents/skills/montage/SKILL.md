---
name: montage
description: Cut clips to music: a montage, trailer, travel or sports edit, or a hype video that lands on the beat and builds.
---

# Montage

A good montage feels played, not laid out. The cuts are the drummer: they follow the song's energy, leave room, and hit when it hits.

## Listen, then look
- `const b = await pm.audio.beats(song)`. Pass the clip on the timeline and its times are composition seconds. `downbeats` start bars; an `onsets` strength over 0.5 is a hit. Under 0.5 `tempoConfidence` there is no steady pulse: cut on the hits, not on a grid.
- The intro is rarely the best part. Pick the song's section by its energy (`pm.media.waveform`), so the drop lands about a third of the way in, and end on a hit or on the last beat of a bar.
- `pm.watch` every clip once and keep a list: the one great second in each, which way it moves, how wide it is. Use the best shot twice before you use a dull one once.

## The order
- **Open** on the strongest image or a spoken line, held for a bar or two over the quiet part. Mute the music under a line, or start it on the line's last word.
- **Build:** a cut every 2 beats, then every beat.
- **The drop:** the best shot, wide, on the downbeat. Let it breathe for a whole bar.
- **Peak:** one short run of half-beat cuts (4 to 8 shots), once. A video that is fast all the way through isn't fast.
- **End:** the last image holds for a bar and stops with the sound.
- Neighbours differ in size, subject or direction. A move that carries on across the cut (left to left, in to in) hides it.

## Lay it down
Every edge is a beat rounded to a frame, never a sum of shot lengths, which drifts:
```ts
const at = [0, ...cutBeats, end].map((t) => Math.round(t * fps) / fps);
const clips = await pm.timeline.assemble(shots.map((s, i) => ({ media: s.media, in: s.in, out: s.in + at[i + 1] - at[i] })));
```
- `in` puts the action on the cut: the step, the splash, the turn lands on the beat, a frame or two early rather than late.
- Slow footage runs 2–3× faster for energy (`pm.timeline.speed`), and its `out` grows to match. A ramp into the drop: `pm.timeline.remap`.
- Match the clips first (color-match), or the cuts flicker between cameras.

## Make it hit
- A punch on the cut: scale from 112% to 100% over 6–8 frames with a hard ease-out, on the big beats only.
- One accent on the drop: a flash of exposure for 2 frames, a shake, or a whip. Not all three, and not on every beat.
- Few footage? Reframe the same clip tighter, split the frame into panels that slide in on successive beats, or freeze a frame.
- The clips' own sound: muted, or one real sound on the drop (a door, a wave) for life.
- Words, if any: one or two, huge, on a downbeat.

## Check
- `pm.review()`: no flash frames, no gaps, no clip out of media.
- `pm.watch("composition")` once through, with sound: every cut on its beat, the drop unmistakable, no shot you would skip.
- Reply with the shape in two sentences: what opens it, where it drops, how it ends.
