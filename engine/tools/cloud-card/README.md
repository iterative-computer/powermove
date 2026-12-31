# Ask the card

Small tests for a Linux machine with an NVIDIA graphics card, run before our renderer goes there. Nothing here is part of the
app, a build or a release, and no picture or project of anyone's is used: the tests make their own.

```sh
python3 ask.py OUTDIR
```

It needs an ordinary user with `sudo` on a throwaway Debian or Ubuntu machine: it installs a few packages with apt and builds two
small C programs. Never run it on a machine you want to keep. It answers in `OUTDIR/answers.json`, one question at a time:

- the card, its driver and Vulkan, which device files exist before anything used it, and what `pm-gpu` and `pm-studio` ask of a device, with rays really traced (`card.c`);
- H.264 and HEVC from the card's encoder: made, opened again, counted and compared with what went in;
- whether drawing, encoding and OIDN still work in an empty box (`box.py`) without network, other files, other processes or
  root, with limits and a list of allowed system calls, and which device files they need;
- whether everything a program could reach from outside the box fails from inside (`try_out.c`). Each try is made outside first. One
  that fails there too proves nothing, and the answer says so;
- OIDN's Linux build on CUDA, on a grainy picture;
- a million answers each for `sin`, `dot` and the shaders' `hash()`, and for `hash()` with its dot product rounded as Apple's cards do (`table.comp`).

`mac.swift` asks a Mac's card the same, and `tables.py compare NAME=DIR ...` says how far apart cards are.

A question that can't be put here is answered "not here" or "unknown", never "no". `--stand-in` puts software in the card's
place (Mesa's Vulkan, x264 and x265 where the system has them): that tries the tests, not a card.

`../cloud-machine/rehearse.py` goes on from here on the same machine: whole projects behind our real walls
([walls](../../../docs/engine/walls.md)). It takes `box.py`, and the driver's encoder library where these tests had to fetch it.
