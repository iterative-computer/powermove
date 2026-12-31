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
`pm_frames::link` (the way between the two boxes).

## A box

`pm_box::boxed` starts one program that has:

- a network, processes, mounts, names and groups of its own, all empty;
- a root with only the folders it is shown, in memory and read-only, and a
  `/tmp` that counts as its memory;
- the handles it is given and no others;
- a user of its own, without any right, and no way to gain one;
- limits on memory (no swap), processes, open files and the size of a file;
- a list of system calls it may make (`pm_box::calls`). Any other is refused.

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
project, its laid-out text, the list of extension layers, LUTs, and SVG shapes.

FFmpeg on Linux is built with the demuxers, decoders and parsers in use and
nothing else, and opens only the `file` protocol. In a sent folder each file is
opened as the one format the Mac found it to be.

## What is written

A job's files are in memory when they are few. Otherwise they are on the
machine's disk, encrypted with a random key that only the kernel has; the file
they are in has no name any more. Both are gone when the last process is, however
it ended. Nothing is swapped, nothing is dumped, and what is logged is a number.

What a box writes on its standard error names files and layers. It goes nowhere.

## What leaves

The fetcher hears lines of numbers from the drawer
([the whole video](whole-video.md)) and drops what isn't one. The video is taken
over only after every process that could write to it is gone: a plain file with
one name, no larger than the order allows. The fetcher hashes and sends it. It
is never opened as a video there.
