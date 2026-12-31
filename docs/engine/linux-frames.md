# Frames on Linux

`pm-frames` draws frames of a project to PNG on Vulkan, through the plan and
render path of an export. It is a test of the picture, not the cloud's
exporter: it writes no movie and uses no graphics card encoder.

## Build

Inside the image of `engine/tools/linux/Dockerfile`, with folders of your own
for `/pm`:

```sh
engine/tools/linux/libs.sh /pm/libs /pm/work   # FFmpeg, dav1d, OpenEXR, libjpeg-turbo
export PM_FFMPEG_DIR=/pm/libs/ffmpeg PM_MEDIA_NATIVE_DIR=/pm/libs/media
cargo build --profile fast -p pm-frames -p pm-glsl --bins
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
