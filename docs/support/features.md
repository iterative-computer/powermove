# What Powermove can do

Everything here is in the free editor. Only Aero, Powermove's own agent, needs the Aerolite plan.

## Motion and editing

- Layers, keyframes and easing on a timeline, with a Graph Editor (value and speed graphs), Easy Ease and hold keyframes.
- Double-click a text layer, then drag over characters in the viewer. In Properties, use **Selected Characters** to change their font, weight, italic, size, tracking or color. Variable fonts also offer axis controls in the same section. Press Esc to return to layer editing.
- Animate text or split it by word, character or line.
- Shape and Pen tools, solids, adjustment layers and null objects.
- Masks and track mattes (alpha, alpha inverted, luma, luma inverted).
- Pro editing: ripple trims and deletes, slip, slide, split and shuttle, Speed/Duration, Time-Reverse Layer and Freeze Frame.
- Cut Out Subject: select video or image layers, then choose Composition › Cut Out Subject. The people in a video (or what stands out when there are none), or what stands out in an image, land on a layer of their own right above, so a title can go behind them. The layer below still shows the subject too, so a blend mode or an opacity below 100% shows it twice. It runs on your Mac. WebM, MKV and AVI video and image sequences can't be cut out yet.
- Transitions: Crossfade, Wipe, Slide and Zoom.
- An Effects panel with built-in effects such as Gaussian Blur, Glow, Film Grain, Chromatic Aberration, Drop Shadow and more. You can add more from the Store or have the agent build one.
- Audio: a Mixer panel with gain and mute, and Separate Audio.

## Colour

- A Color panel with Color Wheels (Lift, Gamma, Gain, Offset), Curves, Color Space Transform, LUTs and CDL.
- LUTs in `.cube` and `.3dl`. Apply one from View › Apply LUT… or Load LUT… in the Color panel.
- A Scopes panel with Waveform, RGB Parade, Vectorscope and Histogram.
- Log footage from Apple, Sony, Panasonic and ARRI. Use View › Interpret Selection As (for example Apple Log, S-Log3, V-Log, LogC3 or LogC4), or Interpret Footage… for more control.
- HDR: tone mapping and gamut mapping, HDR viewing, and HDR export in PQ or HLG.
- Project colour depth of 8-bit, 16-bit or 32-bit float.

Camera raw files can't be imported yet. Export TIFF or EXR from your raw developer first.

## Import

Use File › Import Media… (⌘I), Import Image Sequence…, Import Folder… or Import Captions…, or drag files in.

- Video such as MP4, MOV, M4V, WebM, MKV, AVI, MXF and MTS.
- Images such as PNG, JPEG, GIF, WebP, AVIF, HEIC, TIFF, EXR, DPX, TGA and PSD.
- SVG files, which come in as editable shape layers.
- Audio such as WAV, MP3, M4A, AAC, FLAC, AIFF and OGG.
- 3D models (see below).

## Export

Choose File › Export… (⌘E) or the Export button. Exports run in the background, so you can keep working, and you can queue several.

| Format | Options |
|---|---|
| QuickTime · ProRes | 422 Proxy, 422 LT, 422, 422 HQ, 4444, 4444 XQ |
| MP4 | H.264, or HEVC 10-bit |
| WebM | VP9 |
| PNG sequence | 8-bit or 16-bit |
| Still frame | PNG |
| Project file | a self-contained `.pmv` with its media |

You can also set size and frame rate, SDR or HDR (PQ or HLG), quality, audio (16-bit, 24-bit or 32-bit float PCM), motion blur, transparent background, start timecode, and captions burned in or as `.srt` or `.vtt`. You can save export presets.

GIF export is not offered.

## Proxies and playback

- Proxies made when needed, for all video, or only when you ask, in ProRes 422 Proxy, ProRes 422 LT or HEVC. Set this in Settings › Media.
- Toggle Proxies and Viewer Media in the View menu.
- Preview Resolution in the viewer: Auto, Full, Half or Quarter.
- Background rendering of parts that can't play in real time.

## Captions and transcription

Generate captions from speech with Composition › Generate Captions. Transcription runs on your Mac after you download a speech model in Settings › Transcription. It doesn't use credits.

## 3D

Layer › Add 3D Layer adds shapes, lights, cameras, sky, fog, terrain and scattered trees, bushes, grass and rocks. You can import 3D models such as glTF/GLB, OBJ, FBX, STL and USD/USDZ. Blender files (`.blend`) aren't supported. Export as glTF (`.glb`) and import that.

## The agent

The agent panel works with Aero (with Aerolite), Claude Code or Codex. It can edit your project and build effects, panels and extensions. Its changes are undoable. See "The agent".

## Extensions and the Store

Panels, effects, transitions, themes and keymaps are extensions. Install more from the Store, make your own, or turn any off in Settings › Extensions. See "Extensions and the Store".

## Your workspace

- Rearrange panels, open more from Window › Panel Library, and save workspaces.
- Customize keyboard shortcuts in Settings › Shortcuts. Check for conflicts, reset your changes, or import and export shortcut files.
- Light, dark, or match your system.
- Open projects in tabs or in separate windows.

## Saving and recovery

Projects save as `.pmv` files. Undo history is kept between sessions. If Powermove quits with unsaved changes, it offers to recover them next time.

## What Powermove doesn't do

- It doesn't open After Effects projects or run After Effects plugins.
- It doesn't record your screen.
- It doesn't run on Windows, Linux or Intel Macs.

Missing something? Ask the agent to build it, or tell Mallo and it can be passed to the team as a feature request.
