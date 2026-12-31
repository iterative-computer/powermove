# Laid-out text

Text needs fonts, and the fonts stay on the Mac. To draw a project on a
machine that has none, the Mac lays out every piece of text the export will
ask for and sends the answers. The other machine draws from them and gets the
same pixels, or stops. It never picks a font.

Code: `pm_text::render::lines` (the file and the painter's side),
`pm_render::text::lines` (the renderer's side), `pm_export::render::lay_out_text`
(a whole export), `SvgDocument::text_as_shapes` (SVG files).

## Where it is cut

Two places see a font, and both already had one door:

1. **What the renderer asks of layout**: `TextFonts` and its `TextMeasure`.
   Expressions, anchors, boxes, captions and effects that measure text ask here.
2. **What the painter reads of a glyph**: `scene::Painter::draw`. It reads the
   glyph's own contours (before fake bold, slant and smoothing), a coverage
   mask, a color strike (emoji) or a color paint graph.

Every question is a digest of all it was asked with, to the bit. The Mac keeps
the answer the first time; the other machine looks it up. Nothing is keyed by
time or by layer, so a title that only moves is sent once, and one that turns
or grows past the mask limit sends its contours once.

## Using it

On the Mac:

```rust
let tape = Tape::default();
renderer.set_text_fonts(Some(Box::new(tape.record(fonts()))));
let plan = plan_export_for(&job, &renderer)?;
let text = lay_out_text(&mut renderer, &tape, &job, &plan, &cancel)?;
```

This plans every frame the export plans and draws none: motion-blur samples,
nested compositions, and the frames that `ChromaPolicy` looks ahead at.

3D has text of its own: letters with depth, compositions on the screens and
surfaces of objects, and `text()` in a model written as code. Each asks other
fonts than the renderer's, so all of them record on the one tape
(`pm_studio_scene::Fonts`), and `Renderer::laid_out` prepares the scenes of a
frame without tracing them. The letters of code are CoreText's outlines, kept
as they are.

On the other machine:

```rust
renderer.set_text_fonts(Some(Box::new(SentFonts::open(&text)?)));
```

Then `plan_export_for` and `run_export` as usual, with the same document, job and settings. Another range,
size, scale or motion-blur setting asks other questions.

To record something other than an export, give the renderer
`Tape::record(fonts)` before its first frame and read the tape.

## A question without an answer

The frame fails with `Feature::Text`, naming the text or the glyph. The failure
stays: every later frame of that renderer fails too. A look-ahead that misses
stops the export as well, since skipping it could choose another chroma.

Recording stops for text it cannot send: the same question answered in two ways
(font fallback remembers earlier text), or a measure that is not finite.

## SVG files

Text inside an SVG is not asked for through either door, so the file itself
changes. `SvgDocument::text_as_shapes(bytes)` returns `None` when there is no
text, else the file with each `<text>` as a `<g>` of paths. Whoever packs a
project calls it for each SVG and sends the result in place of the original.

The new file is compared with the old one before it is returned. Text with
emoji, color glyphs, gradients or patterns is an error, and so is text whose
picture depends on it being text (a clip path, a CSS rule on `text`). Off a
Mac, an SVG that still has `<text>` does not open.

## The file

Little-endian. Eight bytes `PMLINES1`, then a raw deflate stream of:

| Part | Content |
| --- | --- |
| Faces | `u32` count. Each: `u8` flags (1 has `sbix`, 2 has a color table, 4 phantom advances, 8 has strikes), `u32` count and that many `u32` color glyphs |
| Pictures | `u32` count. Each: `u32` width, `u32` height, RGBA8 |
| Answers | `u32` count. Each: 16-byte question, `u8` kind, the answer |

| Kind | Answer |
| --- | --- |
| 0 | There is none |
| 1 | Layout: `u32` length, JSON of the type asked for. Faces are numbers |
| 2 | Contours: a path in `f32` |
| 3 | Mask: `u32` width and height, `i32` left and top, one byte a pixel |
| 4 | Strike: `u32` picture, six `f64` of its transform |
| 5 | Color glyph: phase, foreground, and its paint operations |

A path is a `u32` count, then for each element a letter (0 move, 1 line, 2 quad,
3 cubic, 4 close) and its points.

A question is the first 16 bytes of a SHA-256 over its kind and arguments
(`lines::Ask`). Both machines must be the same build: a change to what is asked
or how it is hashed needs a new number in `PMLINES1`.

There is no font and no table of one in the file, and no font's name in what it
says of a face. Text and the family names a project asks for are only in the
project itself.

## Reading a stranger's file

`TextLines::from_bytes` trusts nothing: every count is held against the bytes
left, every index against its table, pictures and masks to 4096 pixels a side,
coordinates to ten million, color glyphs to a bounded stack, and the whole to
512 MB unpacked. A layout answer is checked when it is read: a face or line it
names must exist.

## Not covered

- Solid letters in 3D scenes written as code are shaped by the Mac app, not by
  the renderer's text service. Elsewhere they are an error.
- An export can be split into pieces of the range that was laid out. One case
  stops: untouched footage longer than `chroma_policy::MAX_RUN` frames that runs
  past that range, where a piece can look further ahead than the whole did.
