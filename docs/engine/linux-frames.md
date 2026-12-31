# Frames on Linux

`pm-frames` draws frames of a project to PNG on Vulkan, through the plan and
render path of an export. It is a test of the picture; `pm-movie` makes
the finished video ([whole-video.md](whole-video.md)).

## Build

Inside the image of `engine/tools/linux/Dockerfile`, with folders of your own
for `/pm`:

```sh
engine/tools/linux/libs.sh /pm/libs /pm/work   # FFmpeg, dav1d, OpenEXR, libjpeg-turbo, OIDN
export PM_FFMPEG_DIR=/pm/libs/ffmpeg PM_MEDIA_NATIVE_DIR=/pm/libs/media OIDN_DIR=/pm/libs/oidn
cargo build --profile fast -p pm-frames -p pm-glsl --bins --features pm-frames/oidn
```

`pm-glsl-compiler` has to sit beside `pm-frames`. The image has Mesa's
software Vulkan and no fonts.

## Draw

```sh
cargo run --example pack -- <capture | project.pmv> <root> <seconds>...   # on a Mac
pm-frames <root>/sent/<name> <root>/linux/<name> --floats <seconds>...    # anywhere
cargo run --example compare -- <root> <sheet.png> <rows>
```

`pack` writes the folder of an export ([the folder](sent-folder.md)), the only
thing `pm-frames` reads, and draws the project itself on the Mac beside it,
into `<root>/mac/<name>`. A time has to be the start of one of the export's
frames, because only those have their text laid out; `<name>.times` holds
those `pack` drew.

What cannot be drawn stops with its name and exit code 3.

## Close to the Mac

Off Metal the shaders are naga's. Two things make them round as Apple's cards
do: outputs go to the nearest half float (`glsl/nearest_half.rs`), and a dot
product is written out as fused multiply-adds (`Prepared::fused_dots`). On a
Mac, `pm-frames --portable` draws this way, and gives the Mac's picture for
everything but 3D.

Noise of the kind `fract(sin(dot(...)))` multiplies the last bit of `sin` by
thousands, so it shows another pattern on every card whose `sin` differs.
Software Vulkan is one of them and says nothing about a real card.

Text is looked up by the exact numbers it was laid out for. A sum that decides
one must not use a function that each platform rounds its own way: `pow` is
`pm_expr`'s, `hypot` is `sampling::hypot`.

## 3D

3D is refused by name, on both sides, until a graphics card's was compared with
a Mac's. `PM_FRAMES_3D=1` takes it, for `pack`, `pm-frames` and `pm-movie`:

```sh
PM_FRAMES_3D=1 cargo run --example pack --features oidn -- <project.pmv> <root> --movie --planes
PM_FRAMES_3D=1 pm-movie <root>/sent/<name> <out.mp4>
```

A project draws its 3D in one of two ways, as on a Mac:

- **Studio** (`pm-studio`), the path tracer. All of it is WGSL. A card without
  ray tracing, or one started with `STUDIO_NO_RT=1`, walks the tracer's own
  tree. That is much slower and keeps nothing for what moves; the picture is
  the same but for its noise and its edges. The Mac's export draws at full
  size, denoises and keeps what it knows from frame to frame, and so does this
  one, with the same passes. MetalFX is for previews and drafts; a draft made here
  is denoised like the rest.
- **The old scenes** (`"render3d": "electron"`) are rasterized. Their edges are
  weighted inside the tile on a Mac and by a pass over the samples here
  (`scene3d/karis.rs`).

Open Image Denoise takes the place of the Mac's own denoiser
(`pm-studio/src/denoise/portable.rs`), with the same networks and weights. It
runs on the card, in the memory the renderer drew into, or on the processor
where the renderer does too; `PM_STUDIO_OIDN_DEVICE=cpu` asks for that. Nothing
takes its place: without it 3D stops by name. Its licence and notices are in
`oidn/share/doc/oidn` and go wherever its libraries go.

Before the start the card's free memory is held against the most a picture of
that size takes (`pm_studio::memory`). A picture over 4096 pixels a side is
refused, as on a Mac.
