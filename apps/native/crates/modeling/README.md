# Modelling from a script

`pm-forge` turns a short `.pmm` script into a checked, watertight model. `pm-forge spec` prints the whole language on one page.

```sh
cargo build --release --locked -p pm-modeling-cli
pm-forge build bracket.pmm -o bracket.glb --parts   # size, volume and holes of every part
pm-forge build bracket.pmm -o bracket.stl           # or .3mf, .obj
pm-forge build *.pmm -o out/                        # several models at once
pm-forge build bracket.pmm --preview bracket.png    # four quick views
```

- A build only succeeds when every part is closed and does not cross itself. Errors give the line, the column and the text they are about.
- Likely mistakes, such as a cut that misses the body, are warnings on stderr. The model is still written.
- `bev` and `shell` work on cut and joined bodies as well as on single shapes. A bevel that is too wide for the body is refused. A feature thinner than two walls stays solid.
- GLB files use `EXT_meshopt_compression`. Add `--raw-glb` for readers without it.
- 3MF files are in millimetres with z up. Parts keep their names and colours.
- `cm 48` on the first line sets the units and how many sides round shapes get. `u cm` and `seg 48` do the same separately.
- `S(r,segments,rings)` sets both counts of a sphere.
- Many files in one run are built side by side on several cores. Reports still come in the order given.
- `--json` prints the report in a fixed form for programs.

## Rendering a model in Studio

Build from the native workspace with `cargo build --release --locked -p pm-modeling --features oidn`. Use the Studio OIDN runtime for denoised PNGs.

```sh
target/release/pm-studio-render product.pmm -o still.png --size 1920x1600 --spp 96
target/release/pm-studio-render product.pmm -o instant.png --instant --spp 1 --lighting catalog
target/release/pm-studio-render product.pmm -o detail.png --detail .55,.72,4 --size 1080x900 --spp 96
target/release/pm-studio-render product.pmm -o orbit.png --preview --warm --orbit-frames 30
```

- Stills default to 48 samples and the complete photon budget. With `--instant`, a single in-focus product shot with an opaque shadow catcher, precomputed caustics, hardware ray tracing and Metal OIDN uses the Final film and filters shadows separately. For this path, `--spp` from 1 through 128 sets a minimum. At `--spp 1`, quiet background pixels converge from 8–16 samples, matte interiors from 16–64, polished metal from 48–64, and edges/glass from 64–128. The JSON `spp` field records the request. More samples and separate filters can increase render time.
- Use `--preview` for camera feedback on Metal with OIDN. It defaults to two samples, balanced denoising and a smaller photon budget, and skips refinement. Render the final frame without this flag.
- The orbit benchmark reports per-frame averages and writes the last frame. With `--warm`, `traceMs` excludes the warm-up. Instant rendering includes denoising in this measurement. `totalMs` includes setup, warm-up, every frame and PNG output.
- `--detail x,y,zoom` aims the camera at a point measured from the upper left of the original frame in fractions of its width and height. Use the same aspect ratio to retain the framing. This traces new rays for details that a magnified PNG cannot resolve.
- Default studio lighting puts the bright rim to the side of the camera. Try `--lighting catalog` for highly reflective products. `--lighting hero` restores the original wide rear strip.
- Sharp outer edges get a thin highlight, as the slightly rounded edges of real parts do. Only the shading changes, not the model or its outline. `--sharp-edges` turns it off.
- `ceramic` and `porcelain` have a clear glaze with crisp reflections. Raise the coat roughness for a satin finish, for example `M matte ceramic ccr.25`.
- The modeling presets for steel, ceramic, porcelain and crema affect both Studio and GLB output. Specify material parameters in the model for exact repeatability. Circular holes default to 32 sides for small patterns. Dense patterns reduce that count to control mesh size. Set the segment count explicitly to preserve existing topology, for example `HG(13,7,10,10,2,12)`.

The `pm-forge --preview` option produces a mesh inspection image. Use `pm-studio-render` to judge lighting, materials and contact shadows.
