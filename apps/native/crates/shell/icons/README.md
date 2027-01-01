# Icons

Glyphs the app draws in place of an SF Symbol of the same meaning (`src/icons.rs`
maps symbol names to these files). They are compiled into the binary; nothing is
fetched at run time. SF Symbols remain where AppKit itself draws the glyph inside a
control (pop-up chevrons, switches, menu marks, the window buttons) and for symbols
not mapped yet. The Hand tool and Export use Apple's own filled drawings
(`hand.raised.fill`, and `square.and.arrow.up` at semibold), drawn at the vendored
glyphs' size.

## `pierre/`

From Pierre's icon set: <https://github.com/pierrecomputer/icons>, npm
`@pierre/icons` 0.9.0 (commit 1c93d61bb031, 2026-09-16), licensed under the Apache
License 2.0 (`pierre/LICENSE`). The files are copied unchanged. The filled variant is
used wherever the set has one (`IconHomeFill`, `IconGearFill`, …; the shy
switch uses `IconEmojiSmileFill` in both states, as its dashed twin reads as a sun at 1x);
icons it draws only in line form (`IconEye`, `IconLock`, `IconLink`, …) are used as
they are. Turns and mirrors (align top, middle and bottom are align left, centre and
right turned 90°; the counter-clockwise arrow is `IconReload` mirrored) are applied
when a glyph is drawn, not to the files.

The Pierre name and logo are not used as ours; `IconPierre` is not included, and of the
`IconBrand*` marks only `IconBrandDiscord` and `IconBrandGithub` are (from `@pierre/icons`
2.0.0-beta.6, unchanged): onboarding's last step links to Powermove's Discord server and
GitHub repository with them, monochrome. They are Discord's and GitHub's marks, used only
to name those links. The app's About window carries the notice
(`apps/native/bundle/Credits.rtf`) and the bundle ships the licence text.

## `powermove/`

Glyphs drawn for Powermove where the Pierre set has none (transport, audio and solo
switches, tools, layer kinds, keyframe marks), on the same 16 px grid and in the same
grammar: filled shapes with 1.5 px corner radii, 1.5 px lines with round ends, 5 px
bars, knockouts by mask, no thinner strokes or outlines.

- `distribute-horizontal.svg`: Pierre's own edge line at each side (the
  `IconAlignLeft` / `IconAlignRight` paths) and one 5 px bar between them at equal
  gaps; distribute vertically is the same glyph turned a quarter. Two bars fit only
  with 1 px gaps and read as one block at 1x.
- `solo.svg` / `solo-off.svg`: After Effects' solo switch, a dot: larger and in the accent
  while on, small and dim while off (the timeline tints them).
- `keyboard.svg`: Settings › Shortcuts' tile glyph, a filled key block with the keys knocked out
  (Pierre has no keyboard or command glyph).
- `photo.svg`, `drive.svg`, `blocks.svg`: Settings' Media, Storage and Extensions tiles in the filled style
  (Pierre's image, server and extensions glyphs are outlines).
- `check.svg`, `cloud-off.svg`: a shared project that is up to date, and one the cloud can't be reached for, in Pierre's 1.5 px line.
- `menu.svg`, `maximize.svg`, `restore.svg`: the menu and the window's own buttons where the system draws no frame
  (Linux), in Pierre's 1.5 px line beside its X and Minus. `export.svg` and `hand.svg` stand there for Apple's drawings.
- `bell.svg`, `team.svg`: Home's Notices, and a team (Pierre has neither); the team is `account.svg`'s person twice.
- `prompt.svg`, `window.svg`: the tiles of Settings › Agents' apps that carry no mark of their own (a
  command-line tool, an app).
- `pen.svg`: the Pen tool's nib (filled, with its slit and point); Pierre's pencil means
  rename.
- `blade.svg`, `trim.svg`: the timeline's edit tools on the toolbar's Select segment. Blade is a razor blade at 45° (its
  slot and end notches knocked out); the trim tools share an edit line with a triangle
  each side.
- `plus.svg`: drawn full size in a 2 px line; Pierre's plus (10 of 16 px, 1.5 px) reads
  small beside the search glass.
- `plus-thin.svg`: the Agent composer's "+", the same plus in Pierre's 1.5 px line, drawn
  large and light beside the draft.
- `angle.svg`, `skew.svg`, `opacity.svg`, `corner.svg`, `text-size.svg`, `leading.svg`,
  `tracking.svg`: what a Properties value is, in its well's leading square instead of a
  label. Drawn a size down inside the grid so they sit beside an axis letter as an equal;
  the four corners are one glyph turned.
- `flip.svg`, `stroke-width.svg`, `corners-all.svg`, `corners-each.svg`, `fade.svg`, `speed.svg`,
  `feather.svg`: Properties' other values and small actions in the same grammar; flip vertical and
  fade out are the same drawings turned and mirrored.
- `scale-across.svg` (turned for height), `scale-deep.svg`: scale by axis, in the same line.
- `eyedropper.svg`: the colour picker's eyedropper, in the 1.5 px line of `IconPencil`.
- `stop.svg`: the composer's Stop inside its circle, a 10 px square with 1.5 px corners.
- `powermove.svg`: the Powermove harness's mark in the Agent model menu, the brand mark
  (`assets/brand`) filled in one ink, on its own 141 × 116 box.

Product marks for the Agent chooser come from `apps/native/crates/app/assets/settings-agent-icons`
(see its `ATTRIBUTION.md`): OpenAI's blossom, drawn in the surface's ink, and SVGL's Claude logo
(unchanged), drawn in its own colour.

The composer's Send arrow is Pierre's `IconArrow` turned a quarter, its chevron
`IconChevronSm`, and the provider mark beside a model's name Pierre's `IconSparkle`
(Claude and API or local models: Anthropic asks permission before its artwork is
bundled) or OpenAI's blossom from `app/assets/settings-agent-icons` (see its
`ATTRIBUTION.md`).
