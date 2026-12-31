# The folder of an export

To render a project on another machine, the Mac turns one export into one
folder. The other machine draws from that folder and from nothing else, and
gets the Mac's pictures and sound, or stops and says what it can't do.

Code: `pm-frames`. `contract` is the format, `reading` the facts of a media
file, `layers` the pictures extensions drew, `pack` the Mac's side (macOS only),
and `Sent` the other side.

## What is in it

```text
manifest.json
files/<sha256>       every other file, named by its content
```

`manifest.json` is written in one way only: the fields in the order below,
names in a map sorted, no spaces. The same export gives the same bytes, so the
SHA-256 of the manifest names the whole render. A second export of a changed
project shares every file that stayed the same.

| Field | What it is |
| --- | --- |
| `version` | The format's number, 2 |
| `engine` | The build that packed it. Both machines have to be the same one |
| `composition` | The id of the exported composition |
| `savingAppVersion` | The app that saved the project, or `null`: it decides which revision of an effect an old project draws |
| `settings` | `ExportSettings`, whole |
| `solid` | How 3D is drawn, beyond what the project says: `quality`, a preset's name or the settings that differ from the project's, or `null`; `scale`, its size against the picture's, above 0 and at most 1 |
| `project` | The project, canonical JSON |
| `definitions` | The definitions of the extensions it uses, a JSON list of `DefinitionSnapshot`, or `null` |
| `text` | Its text, laid out ([laid-out text](text-lines.md)) |
| `layers` | The list of layers extensions drew, or `null` |
| `assets` | The media by the asset's id |
| `leftOut` | Ids of assets without a file that the person exports without |
| `files` | Every file named here or by `layers`, with its length |

`project` holds the compositions and assets the exported composition reaches,
and what a person shares of them (`pm_model::shared_tree`). The composition
that was open, when it isn't one of them, is only there with its frame rate:
one without a rate of its own takes that. Comments, history, notes, folders,
the library and every path of the Mac stay home.

### Media

`{"file": {"file": <hash>, "reads": {…}}}` is one file. `reads` is how the Mac
read it: its kind, size, color, rotation, frame count, time base, sound tracks
and so on (`Reading`). The other machine reads it too, and stops with the
asset's id and the facts that differ when it gets anything else.

`{"sequence": {"first", "last", "rate": [num, den], "frames": {<number>: <hash>}}}`
is an image sequence. A number that isn't in `frames` is a missing frame: an
export that comes to it stops with its number.

Most files are the originals, byte for byte. These are made on the Mac:

- **A picture only the Mac reads, or reads differently** (HEIC, PSD, CMYK, an
  ICC profile that needs ColorSync, a JPEG with a gain map) becomes an opened
  picture: the samples the Mac decoded, with their color
  (`pm_media::image::opened`).
- **An SVG with text** has the text as shapes.

A 3D model goes as it is, and so does a picture on one: 3D has readers of its
own, the same on every machine. One that only a Mac reads is refused.

### Layers of extensions

An extension of api 1 to 3 may draw a layer itself, with code that only runs in
the Mac's app. The Mac asks it for every picture the export needs and `layers`
lists them, sorted by composition, layer, time and scale:

```json
{"composition", "layer", "time", "scale", "picture": {"width", "height", "format", "anchor", "size", "uv", "window", "file"}}
```

`time` and `scale` are looked up to the bit. `picture` is `null` where the
extension left the layer to the engine. `file` is a raw deflate stream of the
samples, rows packed tight.

## What decides the picture and isn't a field

Each is refused by name, or decides nothing in a folder that was packed:

- Fonts: their answers are in `text`. No font is sent.
- The preview of the running export is off.
- A render from proxies is refused.

## What isn't taken

`pack` looks at everything first and names everything at once, before a byte is
sent. When it can't tell, it says no.

- 3D layers, scenes and models, and extension layers that draw a mesh, until
  a graphics card's picture of them was compared with a Mac's.
  `PM_FRAMES_3D=1` takes them on both sides, to compare
  ([3D on Linux](linux-frames.md#3d)).
- An effect or shader whose noise decides *where* a picture is read, or by a
  branch *whether* it is.
  `fract(sin(x) * 43758.5)` is another number on every graphics card. As grain
  nobody sees that, nor in which small letter an ASCII effect draws; as a
  displacement the picture bends another way. The compiled program is followed,
  not its name (`pm_glsl::noise`), so an extension's effect counts like a
  built-in one, whatever its settings are. So does one that is moved by a
  picture with noise in it, from an earlier pass, effect or layer, or from what
  it sees beneath it (`Renderer::bent_by_noise`).
  What isn't seen is noise that weighs two places read either way against each
  other (`mix(texture(a), texture(b), noise)`): that counts as grain.
- Clouds and patterns of such noise: noise smoothed between its points, and any
  in a shader layer, an extension's layer or a transition, where no picture
  lies under it. Grain that an effect lays over a picture is taken.
- Text in an SVG that can't become shapes.
- ProRes, WebM, HEVC with alpha, HLG with Dolby Vision, H.264 wider or taller than
  4096, and proxies.
- A picture over 8192 pixels a side, more than 150 GB, or more than 200,000
  files.
- A field of the project that no version of the app writes.
- A picture that an effect or a 3D object reads by itself and only a Mac opens.
- Whatever the engine itself can't draw without Metal and fonts, animated
  pictures among it, which no export draws yet.

## Locked

`pack::Locked` holds the export as it was when the person pressed the button:
the document at its commit, the settings, the definitions, and the version of
every media file (`FileVersion`: length, times, inode), each file of a sequence
too. It can be written to a private file on the Mac and read again after a
restart. A file is hashed while it is read, and its version is compared before,
after, and once more at the end. A file that changed stops the export with its
name. It is never sent as it is now.

## Reading it

A reader treats the folder as a stranger's. `Folder::open` checks the version
first, then that the manifest is written the one way it can be, every id, count
and length against `contract::limits`, and every file against its hash. Names
are hashes, never paths; links are refused; what is asked for and not listed is
a named stop.

No file in the folder opens another. The one kind of file by which the engine
opens others, the list of an image sequence (`pm_media::image::sequence`), is
refused as a file: a sequence is written in the manifest, and the reader makes
the list itself. The rest stays shut in what reads it: an SVG and an SVG inside
it draw no picture by address, a glTF model with an outside buffer or image is
refused, FFmpeg skips a movie's outside tracks (`enable_drefs` is off) and is
built for Linux with neither playlists nor any protocol but `file`, and GLSL has
no `#include`. A LUT, an OBJ model and the laid-out text are read as they are,
and name no file. Whoever adds a format that names others refuses it in
`contract::leads_away`.

Then:

```rust
let sent = Sent::open(folder, work)?;        // work: an empty folder of your own
sent.equip(&mut renderer)?;                  // effects, 3D, laid-out text, layers
let plan = plan_export_for(&sent.job, &renderer)?;
```

`sent.job` is an `ExportJob`; its destination is the caller's to set.
`Stop::Folder` means the folder is wrong, `Stop::CannotDraw` that this machine
can't draw it, each thing by name, and `Stop::NoRoom` that its card has too
little memory for the 3D.

Whoever adds something that decides a picture or a sound adds a field, or a
refusal, and counts `VERSION` up.
