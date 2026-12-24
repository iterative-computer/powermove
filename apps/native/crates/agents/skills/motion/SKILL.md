---
name: motion
description: Motion graphics that look designed: kinetic type, logo reveals, promos, explainers, charts, 3D and metal titles. Timing, easing and the calls that do it.
---

# Motion graphics

Good: one idea the viewer can say back, and every move serves it. The words act out what they mean, the logo is built from its own story, the chart lands on its number.

## Before the first script
- Say the idea in one line, then pick two or three colours, one or two fonts and one kind of move. Use them everywhere.
- Lay out the finished frame first: what the piece looks like when nothing moves. Then animate from and to it.
- Write the beats with times. A line of text needs about 0.3 s a word to read, and at least 1 s still.

## Timing
- Things come in fast and settle slowly: 0.4–0.8 s, ease `[0.16, 1, 0.3, 1]`. They leave faster than they came: 0.2–0.4 s, `[0.7, 0, 0.84, 0]`. A move from one place to another: `[0.65, 0, 0.35, 1]`. Linear is for things that never stop, like a drift or a turn.
- Overlap: start each piece 0.04–0.12 s after the one before, and the next beat before the last one has ended. Never leave the frame empty between beats unless the emptiness is the point.
- Carry something across a cut: a shape that grows into the next background, a word that stays, one direction of travel.
- A scene whose pieces have all arrived in its first second is a slide. Spread what it says over its whole length, something new about every second: a row ticks, a count runs, a line draws, a wheel turns, the camera moves on. Under that, one slow thing never stops: a 2–4 % push on the group, drifting light, a gradient that turns. No bouncing for no reason.
- End on a frame worth a screenshot, held for 1.5 s or more.

## Look
- Big type, real contrast in size (3 to 1 between a headline and its detail), space around it. Tighten large type (`tracking` −1 to −4 % of its size), open small capitals (+10 %).
- Words over a busy picture take an outline (`stroke: 10, strokeColor: "#000000"`); hollow type is a see-through `color` with a `stroke`.
- Depth comes from light: a gradient instead of a flat fill, a soft shadow, a glow on what is lit, a little grain over the whole frame on an adjustment layer.
- Turn on `motionBlur` for layers that travel fast.

## How
```ts
const out = [0.16, 1, 0.3, 1] as const;
const words = ["SHIP", "IT"], ids = [];
for (const [i, w] of words.entries()) {
  const at = 0.2 + i * 0.1, y = 420 + i * 200;
  const id = await pm.text.add(w, { name: w, x: 960, y, size: 190, weight: 800, tracking: -5, align: "center", start: at, duration: 4 - at });
  await pm.keyframes.set(id, "position.y", [{ time: at, value: y + 90, ease: out }, { time: at + 0.6, value: y }]);
  await pm.keyframes.set(id, "opacity", [{ time: at, value: 0, ease: out }, { time: at + 0.25, value: 100 }]);
  await pm.layers.set(id, { motionBlur: true });
  ids.push(id);
}
const group = await pm.layers.agentGroup(ids, "Headline", ids.map((layer, i) => ({ layer, path: "c.text", label: `Word ${i + 1}` })));
for (const p of ["scale.x", "scale.y"] as const) await pm.keyframes.set(group, p, [{ time: 0, value: 100, ease: "linear" }, { time: 4, value: 104 }]);
```
- **Rigs:** a group turns and scales around the middle of its members. To turn around another point, parent layers to a null there and animate the null. A child at (0, 0) sits on the null.
- **Fitting:** `pm.layers.bounds(id)` is the box a layer really covers: size plates, underlines and highlights to words by it, and lay the next word beside it.
- **Reveals:** a mask on the layer (`pm.masks.add`), or type that rises from behind an edge. Bars and plates grow by `c.w`/`c.h`, not scale, so their corners keep their shape.
- **Drawings:** logos, icons, objects, maps, charts and little scenes are SVG you write: `const art = await pm.shapes.svg(markup)`, with an id on every part that will move. `pm.shapes.draw(art.group, { stagger: 0.08 })` traces the lines on, `pm.shapes.morph` turns one shape into another, and each part takes keyframes. Draw the real thing with its details, not a box that stands for it.
- **3D and metal titles:** `pm.scene3d.extrude(text, { finish: "gold" })` gives the letters depth, a bevel, metal and the lights it reflects. Key `rotation.y` slowly, about −25 to 15, and leave room at the sides: the near end grows. A dark, plain background and a `glow` on an adjustment layer finish it.
- **Numbers:** `pm.text.count(layer, { to })`.
- **Sound:** when the piece should have it and there is none, say so, or make simple hits and a bed as WAV files and add them.

## Check
Look at the start, one frame in the middle of each move, each hold and the end, in one sheet: nothing cut off, nothing overlapping by accident, no two frames of one scene alike, text large enough to read on a phone.
