# Export sheet

`File ▸ Export…` (⌘E, also ⌘⇧E — both v1.2.0 bindings) and the toolbar
**Export** button. A window-modal system sheet (language §9 *Sheets*; on
macOS 26+ the system centres it in the window — see language.md).
Shared rules: [README.md](README.md).

Behaviour source: `v1.2.0:apps/desktop/src/renderer/src/legacy/core/exporter.ts`
(dialog `L85–L278`, progress `L292–L330`),
`v1.2.0:apps/desktop/src/renderer/src/core/export-defaults.ts` (formats,
field support, labels). Workflows W069, W070 (B424–B445, B499–B504, A264).

**Scope change:** v1.2.0's fourth export type, **Code** (web animation ZIP),
is not offered — product decision 2026-10-29 (no web export). The three
types are Video, Images and Project.

## 1. Model contract (proposed names)

| State | Values |
|---|---|
| `ExportKind` | `Video` · `Images` · `Project` (remembered format per kind, v1.2.0 `remembered`) |
| `ExportFormat` | Video: `ProRes` (`QuickTime · ProRes`), `Mp4` (`MP4 · H.264 or HEVC`), `WebM` (`WebM · VP9`); Images: `PngSequence` (`PNG Sequence`), `Still` (`Still Frame (PNG)`); Project: `Pmv` (`Project file (.pmv)`) |
| Sub-format | ProRes `profile`: 422 Proxy, 422 LT, 422, 422 HQ, 4444 (default), 4444 XQ. MP4 `codec`: H.264 (default), HEVC · 10-bit. PNG and still `depth`: 8-bit (default), 16-bit. Settings saved without these fields mean the default. |
| `FieldSupport` | per format, v1.2.0's `exportFieldSupport` plus the sub-format row first: ProRes {profile, size, fps, range, mblur, audio, alpha; alpha only for 4444 and 4444 XQ}; MP4 {codec, size, fps, range, quality, mblur, audio}; WebM {size, fps, range, quality, mblur, audio}; PNG sequence {depth, size, fps, range, mblur, alpha}; Still {depth, size, mblur, alpha}; Project {} |
| `scale` | `0.5` · `1` · `2` · `Custom{w, h}` (aspect kept; 16…8192 px) |
| `fps` | 23.976, 24, 25, 29.97, 30, 50, 59.94, 60 |
| `range` | `WorkArea` · `Full` |
| `quality` | `Draft` · `High` · `Max` |
| `captions` | `burn: bool`, `sidecar: None · Srt · Vtt` (only when the project has captions layers) |
| `presets` | `[{id, name, options}]` (app-wide) |
| `ExportRun` | `Idle` · `ChoosingDestination` · `Preparing` · `Rendering{frame, total, eta}` · `Finishing` · `Cancelling` · `Done{path}` · `Failed{message}` |

## 2. Anatomy — settings sheet

Width `m.sheet_width_wide`, inset `m.sheet_inset`. The settings are **AppKit's
own form**, the one Settings' page is made with (`settings_window::form`): the
same page ground, cards, rows, pop-ups, switches, scroller and edge fades. The
panel says what each part is (`group.tsx`, `metadata.settingsLayout`);
`export_form.rs` puts the form in the sheet. Nothing in it is drawn by us.

```
┌──────────────────────────────────────────────────────────────┐
│   Export                        [ Video | Images | Project ] │  t.heading, NSSegmentedControl
│ ┌──────────────────────────────────────────────────────────┐ │
│ │ Preset                            [Share (H.264)       ⌄]│ │  what to start from, and
│ │ Send To                           [ File | Review Link ] │ │  where it goes
│ │ Save As                     Launch Film.mp4   [Choose…]  │ │
│ └──────────────────────────────────────────────────────────┘ │
│ ┌──────────────────────────────────────────────────────────┐ │
│ │ Format                                   [MP4 · H.264  ⌄]│ │  the video
│ │ Quality                                [High · 16 Mbps ⌄]│ │
│ │ Resolution                           [Full · 1920×1080 ⌄]│ │
│ │ Frame Rate                                     [30 fps ⌄]│ │
│ │ Range                               [Whole Composition ⌄]│ │
│ │ Include Audio                                      [ ◯ ] │ │
│ │ More Settings                                          › │ │  opens the rows few change
│ └──────────────────────────────────────────────────────────┘ │
│   300 frames · 10 s · 1920×1080                              │
│ [Queue]                     [Cancel] [Add to Queue] [Export] │
└──────────────────────────────────────────────────────────────┘
```

- **A review link is a place to send the video to, not a kind of export.**
  Choosing it keeps every setting. `Save As` gives way to the link's own rows:
  `Link` (a new one, or one already made), `Name`, and `Link Options`
  (`Allow Download`, `Password`, `Link Ends`). What a web page can't play is
  listed disabled with its reason.
- **Preset is first**: it is what the settings start from. `Save as Preset…` is
  its last choice and shows a name field and `Save`.
- Edges: cards, the type control and the buttons stand on `m.sheet_inset`; the
  title and the summary stand with the words in the cards.
- The sheet is as tall as its settings, up to `m.sheet_body_max` for them and
  what the screen has; only then do they scroll, under Settings' own fades.
- No hairline over the footer and no close button: `Cancel` and Escape close.
- ⓘ is only on rows whose name does not say what they do.
- `Range` offers `Work Area · 2–8 s` only once the work area is narrowed.
- Project: `Save As` and its extensions; the summary says `Every layer stays
  editable. The project goes with its media, effects, keyframes and composition
  settings.`
- Queue: its rows, with a back arrow by the title and `Close` alone below.
- Never say “client”: a link is for anybody.

| Element | Tokens |
|---|---|
| Title | `t.heading` `c.text`, `Export` |
| Kind control | `NSSegmentedControl`, regular, on the title's line, trailing |
| Cards, rows | Settings' (settings.md §3) |
| Summary | `t.minimum` `c.secondary`. Video/PNG sequence: `{frames} frames · {seconds} s · {W}×{H}`; Still: `{W}×{H} · frame at {timecode}`; Project: what goes with it. With a link, a second line says when it can be watched. |
| Default button | `Export`; `Create Link`, or `Send V3` to a link already made; `Ask` when someone else renders |

## 3. Destination and progress

1. Default button → the settings are remembered as this project's export
   defaults (A264) and an **`NSSavePanel`** (still/video/pmv) or
   **`NSOpenPanel` choose-folder** (PNG sequence) opens **as a sheet on the
   Export sheet** (B440: destination before any work). Suggested name
   `{project name}.{ext}`. Cancel returns to the Export sheet with every
   setting intact.
2. Save → the Export sheet is replaced by the **progress sheet** (same width,
   not dismissible by Esc or outside click):

```
┌──────────────────────────────────────────────────────────────┐
│ Exporting “Launch Film”                                      │  t.heading
│ ┌──────────────── live frame preview ───────────────┐        │  16:9 (comp aspect), m.control_radius
│ └───────────────────────────────────────────────────┘        │  on c.viewer surround
│ ▓▓▓▓▓▓▓▓▓▓▓▓░░░░░░░░░░░░░░░░░░░░░░░                         │  NSProgressIndicator bar
│ Frame 120 of 300 · 40 %                     About 2 min left │  t.body tabular / t.body c.secondary
├──────────────────────────────────────────────────────────────┤
│                                                     [Cancel] │
└──────────────────────────────────────────────────────────────┘
```

| Phase | Label (leading) | Trailing | Button |
|---|---|---|---|
| Preparing | `Preparing…` + indeterminate bar | — | `Cancel` |
| Rendering | `Frame {i} of {total} · {pct} %` (+ ` · {extra}` from the encoder) | ETA after ≥ 8 frames and ≥ 1 s: `About {n} min left` (≥ 90 s) / `About {n} s left` | `Cancel` |
| Finishing | `Finishing…` + full bar | — | `Cancel` |
| Cancelling | `Cancelling…` | — | button disabled, title `Cancelling…` |

3. **Done** → the sheet closes; a viewer banner (viewer-chrome.md §2)
   `Exported “{file}”` with `Show in Finder` (4 s, stays while hovered).
   If the app is not active, a system notification with the same text (W044).
   Project export: `Saved “{file}”`. Still: `Exported frame “{file}”`.
4. **Failed** → the progress sheet stays, bar hidden, `exclamationmark.triangle.fill`
   `c.danger` + message `t.body` (`Export failed: {reason}` — reasons from the
   engine in sentence case with the fix), buttons `Close` and `Try Again`
   (default). `Try Again` re-runs the same frozen job to the same
   destination; when the reason concerns the destination (not writable,
   disk full, folder missing) it reopens the save/choose-folder panel on the
   progress sheet, pre-filled. A lost job (no acknowledgement, then reported
   lost) fails with `Powermove lost contact with the export engine. Try again.`
   **Cancelled** → sheet closes, no banner.

## 4. States

| State | Visual |
|---|---|
| **Empty** | N/A (Export is disabled in the menu/toolbar without a project). |
| **Loading** | N/A; capabilities are known before the sheet opens. A format the Mac can't encode is listed disabled with its reason as the menu item subtitle (`H.264 MP4 export is unavailable on this Mac`). |
| **Hover/Focus/Disabled** | system controls. |
| **Error** | inline under the offending row (`Enter a size from 16 to 8192 px.`); default button disabled while invalid. Planning failed: the summary becomes `c.warning` triangle + `Can’t export with these settings: {reason}`, default disabled until a setting changes. Preset save failed: `Couldn’t save the preset. Try again.` (`t.minimum` `c.danger`) under `Save as Preset`, name kept. Preset list failed: `Saved Preset` disabled, detail `Couldn’t load your saved presets.` |
| **Already running** | the Export command while an export runs brings the progress sheet's window forward; the toolbar Export button is disabled with tooltip `Export already running`. |
| **Drag/drop, multi-select, 60 k** | N/A. |

## 5. Keyboard and focus

Initial focus: the kind control. Tab order: kind → each visible row control
top to bottom → Queue → Cancel → default button.
←/→ on the kind control switches kind. Return activates the default button
(except in the preset name field, where it saves the preset). Esc = Cancel
(settings sheet only). ⌘. = Cancel in the progress sheet.

## 6. VoiceOver

Sheet: `Export, dialog`. Kind: radio group `Export type`. Rows: control label =
row label, help = detail. Summary: static text, re-announced (polite) when it
changes. Progress: `Export progress` progress indicator with value
`40 percent, frame 120 of 300`; ETA as help. Done/failed announced.

## 7. Appearance

- Sheet frame: system (glass on 26+, solid under Reduce Transparency).
  Ground and cards are Settings' page's (`pm_shell::settings_window::page_colour`).
- Preview frame sits on `c.viewer`; it is content (no tint).
- Increase Contrast: card borders 2 pt.
- Reduce Motion: no scanning animation over the preview (v1.2.0
  `export-scan` decoration is dropped in all modes).

## 8. Copy

All strings are in §2–§3. Additional: menu item `Export…`; toolbar tooltip
`Export (⌘E)`; disabled-format subtitles as supplied by the engine;
`Export already running`; `Export failed: {reason}`; `Close`; `Try Again`.

## 9. Don't

- Don't start rendering or show progress before a destination is chosen.
- Don't offer Code/web export.
- Don't use a custom-drawn segmented control or toggles; system controls.
- Don't put two accent buttons in the footer; don't label the default `OK`.
- Don't show a fake percentage during Preparing.
- Don't place the sheet yourself; the system positions sheets.
