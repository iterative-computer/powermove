# The walls of a machine that renders in the cloud

A project somebody sent is somebody else's work: its files, its shaders and its
expressions may be made to take over whatever opens them. On a Mac that is the
person's own machine and their own file. In the cloud it is ours. So the part
that opens and draws a project there is treated as taken over from the start:
it has nothing to steal, nobody to speak to, and nowhere to stay.

```text
pm-machine   root. Puts up the walls, starts the rest, ends all of it.
             No network code, and it never reads what a box writes.
pm-fetch     its own user, without rights. Speaks with our server.
             Never looks into the video.
opener box   footage, pictures, sound; the shader compiler. No card.
drawer box   draws and encodes, with the card. Gets pixels, not files.
```

Code: `pm-box` (the walls, `pm-machine`, `pm-try-out`), `pm-fetch`,
`pm_frames::link` (the way between the two boxes), `pm-open` and `pm-movie`
(what runs in them), `engine/tools/cloud-machine/machine.sh` (the machine's
folder from a build).

## A box

`pm_box::boxed` starts one program that has:

- a network, processes, mounts, names and groups of its own, all empty;
- a root with only the folders it is shown, in memory and read-only, and a
  `/tmp` that counts as its memory;
- the handles it is given and no others; the links between the two boxes are
  made in an empty network, since a socket answers for the one it was made in;
- a user of its own, without any right, and no way to gain one;
- limits on memory (no swap), processes, open files, the size of a file, the
  size of the disk and time;
- a list of system calls it may make (`pm_box::calls`). Any other is answered as
  by a kernel that has no such call.

The walls are put up from inside, before the program starts, and then looked at
from outside: the process waits while `pm-machine` compares its places, users,
rights, handles, mounts and limits with what they have to be. If one can't be
put up or isn't seen, nothing starts. No setting leaves one out.

The boxes are one group for the kernel, and end together: with the job, with
the fetcher, or with `pm-machine`, however that ends. All mounts are
`pm-machine`'s own, so the files go with it.

## Before every job

`pm-try-out` stands where the renderer will and tries to get out: to the
internet, a name server, the addresses where a machine is told about itself,
our server, everything that listens on the machine, its host, the fetcher, other
files, processes, handles, and the calls that would give it more rights. It does
so in the opener's place, in the drawer's, and once more with the calls it takes
to reach something allowed, so that it is seen that there is no network, not
only that nobody may ask for one. First it has to hear a socket of ours without
walls: a try-out that never reaches anything proves nothing.

If anything answers there is no job, and the server hears `walls`.

## Where footage is cut from drawing

Most holes in programs like this are in what reads files: FFmpeg, dav1d, OpenEXR,
libjpeg. Those run in a box without the card, whose driver is the largest thing
a renderer could break out through.

The cut is where `pm-media` is asked for something (`pm_media::elsewhere`), not
inside a decoder and not in `pm-render`:

- **What crosses is small and plain.** A question is "frame 81 of this file". An
  answer is planes of numbers with a size. A cut below, at the decoder, would send
  packets back and forth for every frame, and leave the demuxers, which are just
  as large, beside the card. A cut above, in `pm-render`, would take caches,
  timing and interpretation along, which every viewer on the Mac shares.
- **It is one place.** Every C library is called from `pm-media`, and everything
  that wants a file read goes through five of its functions: open a movie, read a
  frame, read a still, ask if it moves, read sound (`pm-audio` asks for that).
- **The Mac doesn't change.** Nobody sets an opener there, and then these
  functions do what they always did, in the same process.

The drawer refuses to read media itself: with an opener set, the functions that
start FFmpeg, dav1d, OpenEXR and the picture readers say no. It never opens a
second way when the first one fails.

What comes back isn't trusted. The drawer works out from the kind and the size of
a picture which planes it must have, and how many bytes, and takes nothing else.
Counts, lengths and indexes have limits. An opener that is taken over can lie
about the pixels of the project it was sent with, and no more than that.

Shaders cross the same way: the text goes to the opener's box, where each is
compiled in a process of its own, and the program that comes back is checked by
the translator's own validation before the card sees it.

Some files are still read in the drawer, all by Rust code without C: the
project, its laid-out text, the list of extension layers, LUTs, SVG shapes, and
the models, textures and surroundings of 3D, which has readers of its own. The
textures inside a model of an old scene (`"render3d": "electron"`) are read by
the libraries above, so their bytes go to the opener like a file. The denoiser
of 3D is C++ and in the drawer; what it gets are the renderer's own pixels.

FFmpeg on Linux is built with the demuxers, decoders and parsers in use and
nothing else, and opens only the `file` protocol. In a sent folder it opens the
files the Mac found to be movies and no others, each as the one format it was
found to be: a list of other files that is called a movie stays a file nobody
can read. The drawer has FFmpeg too, for the encoder, and opens one file with
it: the video it just made, to check it.

What it costs is a copy: about a millisecond for a 4K picture of 8 bits, three
for one of 10 bits 4:2:2, in a container on an M4 Max. Three seconds of four 4K
movies take as long to read there as in one process
(`how_long_footage_takes` in `pm-frames`' `link` test).

## What is written

A job's files are in memory when they are few. Otherwise they are on the
machine's disk, encrypted with a random key that only the kernel has; the file
they are in has no name any more. Both are gone when the last process is, however
it ended, and if it was while that disk was made, the next start takes away what
is left of it. Nothing is swapped, and what is logged is a number.

No process is dumped, the fetcher with its pass no more than a box:
`pm-machine` says so of itself before it starts anything. On a machine whose
dumps go through a socket, which no limit stops, it ends right there, and the
server only hears that nobody comes.

What a box writes on its standard error names files and layers. It goes nowhere.

## What leaves

The fetcher hears lines of numbers from the drawer
([the whole video](whole-video.md)) and drops what isn't one. The video is taken
over only after every process that could write to it is gone: a plain file with
one name, no larger than the order allows. The fetcher hashes and sends it. It
is never opened as a video there.

## How it ends

| It ends with | The server hears |
| --- | --- |
| the folder or its settings don't read (10, 11) | `folder` |
| a layer, a file or a format isn't for here (12, 20, 22, 23) | `cannot_draw` |
| a layer's file isn't there (21) | `missing` |
| no room (51, or before it began) | `disk` |
| the video failed its check (60) | `broken` |
| a box used up its memory, the card has too little for the 3D (45), or the machine for its encoder (46) | `memory` |
| too much time, a signal, or anything else | `crashed` |
| a file isn't what the list says, or the server's name leads nowhere | `lost` |
| a wall isn't there, or doesn't hold | `walls` |

With it go the frame, and the short ids of the composition, the layer and the
file it stopped at, where the renderer named them ([the whole
video](whole-video.md)). Whoever has the project finds the layer by that; the
server can't.

## The machine's folder

```text
/opt/powermove/pm-machine, pm-fetch, try/     one for all versions, always the newest
/opt/powermove/engines/<version>/{bin,lib}    the renderer of one version of the app
/opt/powermove/engines/<version>/notices/     the denoiser's licence and notices
/opt/powermove/card/                          the driver, copied on the machine itself
```

`machine.sh base`, `engine <version>` and `card` make the three. `pm-machine`
is started as root with `POWERMOVE_TICKET` and `POWERMOVE_ORIGIN`, and needs
control groups v2 with memory and processes, `cryptsetup` and `mkfs.ext4`.

## Showing it

Everything but the card's own driver runs in a Linux container with root's
rights, with Mesa's processor-only driver in the card's place:

```sh
PM_LOSSLESS=1 machine.sh engine <folder> trial      # and base, and card
cargo run --example pack -- <project.pmv> <root> --movie     # on a Mac
cargo run -p pm-frames --example hostile -- <hostile>
cargo build -p pm-box -p pm-fetch --bins --examples --features pm-box/trial
PM_MACHINE=<folder> PM_SENT=<root>/sent/<name> PM_HOSTILE=<hostile> \
  cargo test -p pm-fetch --features pm-box/trial --test job -- --ignored --test-threads 1
```

They hold a job for the server's side of it, a renderer that is a stranger, a
whole project, jobs killed at every step, and projects that mean no good.

A container can't show what depends on the card: which device files, libraries,
places in `/proc` and `/sys` and system calls its driver needs (what isn't
listed is refused, so it would draw nothing, not more), whether the machine
gives root its own control groups and mounts, and the encoder.

`engine/tools/cloud-machine/rehearse.py` finds that out on a machine with a card.
It starts `pm-machine` as it is, with a ticket, against a stand-in for the
server on the same machine, and writes down how long every part took and what the
card, the processor and the two boxes used. Then it draws a tiny project without
walls under `strace`, and in a box of the same rules (`cloud-card/box.py`) with
what the driver used and the lists lack, less of it each time, until only what it
can't do without is left: that belongs on the lists. Two things to know before a
machine is chosen: `/dev/nvidia-uvm` is only there after something used the card,
so `machine.sh card` goes after a first encode; and nothing starts where
`/proc/sys/kernel/core_pattern` begins with `@`.

`apps/cloud/test/cloud-real-machine.test.ts` has the real server give a job to a
real `pm-machine` in a container. It runs by hand and says at its top what it needs.
