---
name: color-match
description: Bring log footage back to normal colour, match cameras for exposure, white balance and contrast, and apply a look the person describes.
---

# Colour matching and looks

Good grading disappears: cuts between cameras feel like one room, skin stays natural.

## Log and HDR first
- `pm.media.understand()` reports each clip's colour encoding. Log footage (Apple Log, S-Log3, V-Log, LogC) goes back to Rec.709 before anything else: `pm.color.grade(clips, { fromLog: true })`.
- Flat, grey footage with no log curve named: ask the person which camera and picture profile it was rather than guessing.
- A LUT the person supplies: `pm.color.lut(layer, file)`, on an adjustment layer when it is for a whole scene.

## Matching cameras
- Look before changing anything: `pm.look.source` on a clean frame of each camera, face and neutral surfaces (white wall, paper) well lit.
- The best-exposed main camera is the reference; bring the others to it.
- Order: exposure and contrast, then white balance (warmth for amber/blue, tint for green/magenta), then shadows, highlights and saturation.
- Small moves. Check skin never turns orange, magenta or green, and blacks stay clean.
- The same grade on every clip from one camera.

## A look the person names
- "Warmer", "cinematic", "black and white": `pm.color.grade(clips, { look, strength })` with `look` one of natural, cinematic, warm, cool, punchy, muted, blackAndWhite. Start at strength about 0.5–0.7 and judge on a frame. Do what they asked and no more.
- A look for the whole edit goes on an adjustment layer above it.

## Check
- `pm.look.frames` either side of each camera cut, and before/after the look: skin, brightness and contrast match.
