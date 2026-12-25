---
name: color-match
description: Bring log footage back to normal colour, match cameras for exposure, white balance and contrast, and apply a look the person describes.
---

# Colour matching and looks

Good grading disappears: cuts between cameras feel like one room, and skin stays natural.

## Log first
- `pm.media.understand()` reports each clip's colour encoding. Log footage (Apple Log, S-Log3, V-Log, LogC) goes back to Rec.709 before anything else: `pm.color.grade(clips, { fromLog: true })`.
- Flat, grey footage with no log curve named: grade it by eye on real frames (contrast, white balance, saturation) and say in your reply that knowing the camera and picture profile would make the conversion exact. Don't stop to ask, and don't pick a curve by guess.
- A LUT the person supplies: `pm.color.lut(layer, file)`, on an adjustment layer when it is for a whole scene.

## Match cameras
- Look before you change anything: `pm.look.source` on a clean frame from each camera, with a face and a neutral surface.
- The best-exposed main camera is the reference. Bring the others to it.
- Order: exposure and contrast, then white balance, then shadows, highlights and saturation. Small moves.
- One grade for every clip from one camera.

## A named look
- "Warmer", "cinematic", "black and white": `pm.color.grade(clips, { look, strength })`. Looks: natural, cinematic, warm, cool, punchy, muted, blackAndWhite. Start at a strength of 0.5–0.7 and judge it on a frame.
- A look for the whole edit goes on an adjustment layer above it. Do what they asked and no more.

## Check
- `pm.look.frames` either side of each camera cut, and before and after the look: skin, brightness and contrast match, blacks stay clean.
