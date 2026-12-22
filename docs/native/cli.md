# Headless CLI

`engine/crates/pm-cli/native` builds **pm-cli** (package `pm-native-cli`): project
reads, edits, frames, export, migration dry runs and validation without the app.
It uses the kernel actor and the MCP catalog, planners and digests. It is its own
Cargo workspace, separate from the engine's render and parity `pm-cli`, so do not
install both under one name.

## Build

```sh
source engine/env.sh
cargo build --locked --manifest-path engine/crates/pm-cli/native/Cargo.toml
cargo test --locked --manifest-path engine/crates/pm-cli/native/Cargo.toml
```

## Commands

| Command | Arguments | Behavior |
|---|---|---|
| `open PROJECT`, `info PROJECT` | `--args JSON` or `--args-file FILE` | Verified open; the `get_project_state` digest with its paging options |
| `timeline PROJECT` | MCP `get_timeline` arguments | The MCP timeline digest |
| `apply PROJECT --output NEW.pmv` | MCP `apply_commands` arguments | Plans the whole batch, applies it as one transaction and saves to the new file |
| `render-frames PROJECT` | MCP `render_frames` arguments | One to five PNGs at the opened revision |
| `export PROJECT --output NEW.mp4` | MCP `export_video` arguments | Exports and returns the output path. ProRes destinations end in `.mov` |
| `migrate PROFILE --dry-run --scratch NEW_DIRECTORY` | none | Runs the first-launch importer on a verified private copy |
| `validate PROJECT` | none | Checks the container, document, media checksums and layer references |

```sh
pm-cli info project.pmv --args '{"indexOnly":true,"layerLimit":100}'
pm-cli apply project.pmv --output edited.pmv \
  --args '{"label":"Move title","commands":[{"type":"set_property","target":"title-id","path":"position.x","value":320}]}'
pm-cli render-frames edited.pmv --args '{"times":[0,1],"width":720}'
pm-cli export edited.pmv --output out.mp4 --args '{"format":"mp4","range":"work","audio":true,"motionBlur":true}'
```

`--args-file -` reads stdin, up to 16 MiB. Unknown, repeated or inapplicable options
fail. `--expected-source-hash SHA256` refuses when the file has changed since it was
read; `--expected-revision N` guards the opened session.

## Output and exit codes

Stdout is one line holding one MCP result; diagnostics go to stderr.

| Exit | Meaning |
|---|---|
| 0 | Completed, or a clean validation report |
| 1 | Kernel, engine or migration failure, or validation issues |
| 2 | Usage, schema, unsupported arguments or an existing destination |
| 3 | The backend is not available in this build |
| 4 | Source hash, source version or revision conflict |
| 5 | File, stdin or stdout failure |

## Safety

- The input project is never replaced or deleted, and an output must not exist yet.
- If an edit was applied but could not be saved, its journal is kept and stderr says
  where: `{"recoveryJournal":"…"}`.
- A migration dry run works on a copy, checks the source before and after, and never
  reads the Keychain. `needs_secret_consent` means the importer stopped there.
- Validation covers structure only: not fonts, effects, original media or how the
  picture looks.

Frames and export need macOS (Metal, VideoToolbox and the native font service).
Elsewhere they exit 3. The `test-double` backend writes labelled synthetic output for
tests; it does not draw the project. The CLI does not run extensions, so a project
that needs one for a layer or effect fails instead of rendering without it.
