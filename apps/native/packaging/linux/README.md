# Linux folder

Powermove requires x86-64 Linux with glibc 2.39 or later (Ubuntu 24.04,
Debian 13, Fedora 40 or newer). Downloading speech models requires
`/usr/bin/curl` and the system CA certificates.

For local captions install Clang, CMake, Ninja, glslc, libvulkan-dev and
spirv-headers in the build environment. From the repository root run

```sh
engine/tools/linux/transcribe.sh "$PWD/out" "$PWD/work"
export PM_TRANSCRIBE_RUNTIME="$PWD/out/transcribe"
```

The distribution requires this bundle. It includes the CPU modules and
Vulkan, picked automatically at runtime. Set `TRANSCRIBE_BACKENDS=cpu`
before starting the app to keep the speech runtime off the graphics driver.
A local desktop test without the bundle cannot generate captions.

To test speech, word times and cancellation with the real runtime, install
`espeak-ng` and run the following from `apps/native` with the runtime above.
The first command downloads the recommended model and word timing aligner.
The download test fetches the aligner again in a temporary folder.

```sh
models=$(mktemp -d)
cargo run --locked --release -p pm-transcribe --example fetch_models -- "$models" cohere-transcribe-2.0-nano
export PM_TRANSCRIBE_MODEL="$models/cohere-transcribe-2.0-nano/cohere-transcribe-2.0-nano-Q4_K_M.gguf"
export PM_ALIGNER="$models/wav2vec2-base-960h/model.safetensors"
export PM_REAL_DOWNLOAD=wav2vec2-base-960h
cargo test --locked --release -p pm-transcribe --test speech --test aligned -- --ignored --test-threads=1
```

Use an x86-64 Ubuntu 24.04 build environment with Python 3, binutils and
patchelf. Install libvulkan1, libwayland-client0, libwayland-server0,
libwayland-egl1, libegl1, libgbm1, libdrm2, libxext6 and xkb-data. Build
the app, the shader compiler, the Store helper (`pm-store-helper` of
`pm-runtime-v8`), the visual reply viewer (`pm-visual-helper` of
`pm-compat-host`) and the media libraries there. Package from
that checkout with the Cargo cache, Rust standard library notices, installed
JavaScript dependencies and Debian copyright files still present. The
packager reads them offline. About Powermove opens the credits and licences
in `share/doc/powermove/NOTICE.txt`. On a desktop without Cargo the
`--local` test folder omits the generated notices and must stay local.
Set `PM_FFMPEG_DIR` and `OIDN_DIR` to the library prefixes. For video
thumbnails, filmstrips and skim previews in the Project panel, build
`ffmpeg` and `ffprobe` under `$PM_FFMPEG_DIR/bin` with the `scale`,
`thumbnail` and `tile` filters and raw video and PNG output.
The packager copies both when present. Pass the app, the shader compiler, the
Store helper and a fresh output directory. The viewer is taken from the
app's folder.

```sh
python3 package.py /path/to/powermove-native /path/to/pm-glsl-compiler /path/to/pm-store-helper out
```

The Agent's core needs the pinned Zig: run `apps/native/vendor/fx/install-zig.sh`
once. Without it the app holds only a stand-in, so build the app with
`--features pm-agents/require-core`, which fails instead.

Build the app with the `dist` profile and these in the environment, and the
compiler with `--release`:

```sh
PM_BUILD_COMMIT=<commit> CARGO_PROFILE_DIST_STRIP=none CARGO_PROFILE_DIST_SPLIT_DEBUGINFO=off
```

The package that is given out also needs `--features telemetry` in the app's
build and `--release` for the packager, which then puts the app's identifier in
`share/powermove/info.json`. Only an app that has both sends usage and crash reports,
and only while the person shares them
([docs/telemetry.md](../../../../docs/telemetry.md)). A package for a test is
made without `--release` and sends nothing, whatever its app was built with.

`--version x.y.z` is the version the app shows and compares with its feed's.

## Updates

With `--feed` and `--key` (the public half) the app updates itself from that
appcast, in the same format and with the same kind of signatures as the Mac's
(`crates/updater`, `crates/app/src/updates/linux.rs`). A package with `--release`
takes an HTTPS feed, any other only one on this computer. `release.sh linux`
makes the feed ([docs/native/release.md](../../../../docs/native/release.md)).

The next version waits in `.Powermove-update` beside the app's folder, and the
two are exchanged in one step as the app quits, so the folder's path, which the
desktop entry and the agent apps hold, never changes. The old version stays there
until the new one has shown its window. If the new one ends before that, the
launcher has the old one take its place back at the next start, and that version
isn't offered again. The app replaces its folder only if the folder and the one it
is in belong to the person, nothing else lies at its top, and the disk can exchange
two folders in one step. Otherwise Check for Updates… says that there is a new
version and opens the releases page. A package for a distribution leaves `--feed` out.

## Symbols

The packager takes line numbers out of every program and library it ships, and
function names out of all but the app, whose hangs and panics name their calls
as they happen. It keeps those of the app, the compiler and the Store helper in
`out/Powermove-debug`. Keep that folder with the build: it isn't shipped, and
without it a crash can't be read.

Crash reports name their calls once PostHog has the release's symbols. It finds
them by the program's build id, which the linker writes and both halves keep.
With the release's key in `POSTHOG_CLI_API_KEY`:

```sh
POSTHOG_CLI_HOST=https://us.posthog.com POSTHOG_CLI_PROJECT_ID=766251 \
  posthog-cli symbol-sets upload --directory out/Powermove-debug
```

`tools/linux/trace.py Powermove-debug <event.json>` reads an event copied from
PostHog without that, a hang too. A panic's log is
`diagnostics/last-panic.log` in the profile. A crash in machine code, ours or a
library's, leaves `crashes/crash-<time>-<pid>.log` there, and the last five
stay. The `build=` in both is the commit:

```sh
tools/linux/trace.py Powermove-debug last-panic.log
```

Libraries that the graphics driver or the sound system also load, and
Fontconfig, come from the system. `lib/stand-in` holds ours for a system without them.

The folder and tarball contain the same files. Extract the folder anywhere,
then run `Powermove/bin/powermove-native`. A desktop session supplies
the GPU driver and xdg-desktop-portal with a file chooser backend. OIDN
loads its CUDA device only on machines with that driver. When there is no
system Fontconfig configuration, the launcher points it to a packaged copy
of Inter. The folder also includes keyboard layouts for systems without
XKB data. Explicit `FONTCONFIG_FILE` and `XKB_CONFIG_ROOT` settings take
precedence.

To register the app, run `Powermove/install-desktop` from the folder's final
location, and again after moving the folder; `README.txt` in it tells people so.
It installs the desktop entry, icons and project type under the user's XDG data
directory and leaves existing default applications alone. It is a plain `sh`
script; the desktop's own `update-mime-database` and `update-desktop-database`
read the new files. Started from a file manager, it says what is left to do in
a window: the terminal that GNOME's Files opens for it stays until Enter, and
without one it asks `zenity`, `kdialog` or `notify-send`, whichever is there.

Inviting, joining, sharing code and what costs money need the person's yes,
which polkit asks for. It knows Powermove's questions from
`share/polkit-1/actions/com.zellzoi.powermove.policy`, which has to lie in
`/usr/share/polkit-1/actions`: a package puts it there, and with the folder
`install-desktop` says the command that does. Without it those things are
refused. The account's sign-in and its key are in the desktop's keyring, and
without one there is no signing in.

While that keyring is open, any program that runs as the same person, an agent's
shell among them, can read both, and with the key it can give the yes without
polkit's question. A Mac's key stays in its Secure Enclave, where no program can
read it; Linux has nothing like it that programs may use on every computer.

`Powermove/control` names what the app calls or reads outside its folder, in
the form of a Debian package's control file: curl, the system's certificates
and the desktop portal. `install-desktop` says which of the first two are
missing. Keep it true when the app starts to use another program.

`Powermove/install-desktop --remove` takes all of that out again, and
Powermove out of the agent apps it was added to. It deletes what Powermove
can make again, such as its caches. Projects, settings, speech models and agents
stay, and it says where, with what was installed for everyone on the computer.
Then the folder itself can be deleted.

## The agents

The Agent panel downloads Claude Code and Codex from npm the first time each is
used, checked against the size and SHA-512 pinned in the build, or in a newer
approval (`docs/native/runtime-updates.md`), and keeps both programs, and the sign-ins made in them, in Powermove's profile. A login that
Claude Code or Codex already has on the computer is never looked for. Aero works
with a Powermove account.

In Project access a command of Codex or Claude Code writes in the project and
the temporary folders and nowhere else, as on a Mac; it can read everything and
use the network. Their own sandboxes see to that with `bubblewrap`, and Claude
Code's with `socat` too. `control` recommends both. Before such a run the app
tries whether the system lets a program make that sandbox, and refuses the run
where it doesn't (`crates/agents/src/reach.rs`). Nor can a command have another
program write for it: the session's and the system's services, containers,
terminals and the screen are closed to it. Closing the sockets that have no
path, as X11 has one, takes Linux 6.12 or later with Landlock on; before that
they stay open to Codex's commands. What the person allows outside the project,
and their own MCP servers, run as freely as they do. Claude Code's commands
reach a server on this computer only through the proxy its sandbox sets.

Ubuntu stops `bubblewrap` until AppArmor has a profile for it. Its own,
`bwrap-userns-restrict`, does for Codex and for visual replies; 25.04 and later
load it, and for 24.04 `install-desktop` says the command. To undo that:
`sudo apparmor_parser -R /etc/apparmor.d/bwrap-userns-restrict`, then delete that
file. Under this profile Claude Code can't run commands
(https://github.com/anthropics/claude-code/issues/43454), so there it works with
Full access, or where an administrator gave it a `bubblewrap` of its own
(`sandbox.bwrapPath` in `/etc/claude-code/managed-settings.json`).

For a local test on a newer build system, `--local` produces only a
`Powermove-local` folder. That folder may require a newer glibc.

## Visual replies

An agent can answer with a small page (`publish_visual_reply`). Its card in the
conversation opens it in a window of `pm-visual-helper`, a program beside the
app that runs once for every open window and ends with it. It looks for the
system's WebKitGTK (`libwebkitgtk-6.0.so.4`, else `libwebkit2gtk-4.1.so.0`),
which the package neither holds nor needs. It shows a page only inside
WebKit's own sandbox, which needs `bubblewrap` and lets nobody turn it off here.
Where either is missing, the card has the page's text. On Ubuntu that sandbox
needs the AppArmor profile named above too.
