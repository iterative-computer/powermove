#!/usr/bin/env python3
"""hear.py <sound.raw>: each stretch of sound in a recording (s16le, 48 kHz,
stereo), its silent hundredths of a second, and the note on either side."""
import array
import sys

RATE, PIECE = 48000, 480  # a hundredth of a second
sound = array.array("h")
with open(sys.argv[1], "rb") as file:
    data = file.read()
sound.frombytes(data[: len(data) // 4 * 4])
sides = {"left": sound[0::2], "right": sound[1::2]}
loud = [any(max(map(abs, side[i : i + PIECE])) > 160 for side in sides.values())
        for i in range(0, len(sides["left"]) - PIECE, PIECE)]
# A pause is a tenth of a second or more.
runs = []
for i, on in enumerate(loud):
    if on and runs and i - runs[-1][1] < 10:
        runs[-1][1] = i + 1
    elif on:
        runs.append([i, i + 1])
for start, end in runs:
    said = [f"{(end - start) / 100:.2f} s, {loud[start:end].count(False)} silent hundredths"]
    for name, side in sides.items():
        side = side[(start + 5) * PIECE : (end - 5) * PIECE]
        ups = [i for i in range(1, len(side)) if side[i - 1] < 0 <= side[i]]
        note = f"{(len(ups) - 1) * RATE / (ups[-1] - ups[0]):.0f} Hz" if len(ups) > 2 else "nothing"
        said.append(f"{name} {note}")
    print(", ".join(said))
if not runs:
    print("silence")
