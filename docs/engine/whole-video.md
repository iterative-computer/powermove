# The whole video on Linux

`pm-movie` makes the finished video, with sound, from the folder a Mac packed
([sent-folder.md](sent-folder.md)) and nothing else. It runs the export itself (`pm_export::render`): the frames,
their conversion and dither, the mix, the timecode and the order are the ones a
Mac's export has. Only the encoder, the container and the reader that checks
the file are Linux's own (`pm_export::movie`).

```sh
pm-movie <folder> <out>
```

The folder's manifest says what to make. The video appears at `<out>` once it is
checked, or not at all. A file is never overwritten.

## What it makes

H.264 (High) and HEVC (Main, Main10) from an NVIDIA card, in MP4 or MOV, 8 bits
SDR or 10 bits SDR, HLG and PQ. Limited range, chroma to the left for SDR and at
the top left for HDR, `mdcv` and `clli` for HDR, a keyframe at least every two
seconds, B-frames, AAC or PCM sound, `tmcd` with drop frame and reel in a MOV.
An MP4 has its index first.

ProRes, Dolby Vision, HEVC with alpha and WebM are made on a Mac only. They, and
what this card lacks, stop the export before a frame is drawn. It never makes
another format than the one it was asked for.

The card is reached through FFmpeg's NVENC, built from NVIDIA's MIT headers
(`engine/tools/linux/sources.lock`). The driver on the machine has to be 530.41
or newer.

## What it tells

Lines on the standard output, made of numbers, codes and shortened ids, because
these lines leave the machine. Words go to the standard error, and those stay.

```
frames <n>                         how many frames it will have
drawn <n>                          encoded so far
checked <n>                        frames of the finished file checked so far
finished <bytes> <frames> <samples> <peak> <over>
stopped <code> <frame> <composition> <layer> <asset>
```

`samples` counts the sound's sample frames, `peak` is the mix's loudest sample
in thousandths of full scale, `over` how many samples went over it. An id is
the first 16 digits of its SHA-256, `-` where there is none; whoever has the
project finds the layer by it. One `stopped` line for every place, at most 64.

| Code | It stopped because |
| --- | --- |
| 1 | it was cancelled |
| 10 | the folder cannot be read |
| 11 | the settings do not go together |
| 12 | only a Mac makes this format |
| 20 | a layer cannot be drawn here, or its text was not sent |
| 21 | a layer's file is not in the folder, and nobody chose to go without it |
| 22 | a source frame is damaged |
| 23 | a source frame or sound does not read for another reason |
| 24 | a file changed on the Mac since the export was asked for; only packing says it |
| 30 | drawing failed |
| 31 | mixing failed |
| 32 | nothing was finished for 15 minutes (`PM_MOVIE_PATIENCE`, in seconds) |
| 40 | there is no card that draws |
| 41 | there is no card that encodes, or its driver is too old |
| 42 | the card has no HEVC |
| 43 | the card has no 10-bit HEVC |
| 44 | the card does not encode this size |
| 45 | the card has too little memory for the 3D, by what is free before the start or while drawing |
| 46 | the machine has too little main memory free for the card's encoder, which pins up to 450 bytes for each pixel of a frame |
| 50 | encoding failed |
| 51 | the disk is full |
| 52 | the file could not be written |
| 60 | the finished file failed its check, and is gone |

It exits with 0 only when the video is there. Without a `stopped` line it
crashed or was killed.

SIGTERM and SIGINT cancel it, and so does nobody reading its lines any more. A
stop of any kind removes what was half made. A kill cannot be answered: the next
`pm-movie` next to the same `<out>` removes what it left (`atomic::set_ledger`).

## The check

The finished file is opened again: its index is read (`mp4box`), and every frame
and sample is decoded on the processor (`movie::reader`). What it has to be is
the Mac's own list (`verify::examine`): the tracks, their tags and times, every
frame's picture against the frame the encoder was given, the sound's length.

## Without a card

A machine without a card can still show which frames an encoder was given. With
the `lossless` feature of `pm-frames`, and libraries built with
`PM_LOSSLESS=1 engine/tools/linux/libs.sh`, the video holds its frames without
loss (FFV1) in the same container, through the same path. That build is for
tests and is never shipped.

```sh
cargo run --example pack -- <project.pmv> <root> --movie --planes   # on a Mac
pm-movie <root>/sent/<name> <out.mp4>                               # on Linux
ffmpeg -i <out.mp4> -f rawvideo -pix_fmt nv12 - | cmp - <root>/mac/<name>.yuv
```

`--planes` writes what the Mac's encoder would be given for the project
itself: every frame's planes, and the mix as 32-bit floats.
