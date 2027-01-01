#!/usr/bin/env python3
"""see.py <picture> [<regex> [x0,y0,x1,y1]]: every line of words on a picture
with its place, or the middle of the first words that fit the regex (within the
box). Ends with 1 when none do. Places are in points: a picture taken at PM_SCALE
has more dots than that."""
import os
import re
import subprocess
import sys

name = sys.argv[1]
want = sys.argv[2] if len(sys.argv) > 2 else ""
box = sys.argv[3] if len(sys.argv) > 3 else ""
x0, y0, x1, y1 = map(int, box.split(",")) if box else (0, 0, 0, 0)
scale = float(os.environ.get("PM_SCALE") or 1)
part = "crop={}:{}:{}:{},".format(*(round(n * scale) for n in (x1 - x0, y1 - y0, x0, y0))) if box else ""
# Dots to a point for the reader, and the picture as it is or its negative: small
# figures and white words are not read in every look.
looks = ((3, ""), (3, ",negate"), (4, ""), (4, ",negate"))
for LARGER, negate in looks if box else looks[:2]:
    picture = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", name, "-vf",
         f"{part}scale=round(iw*{LARGER / scale}):-1:flags=lanczos,format=gray{negate}",
         "-f", "image2pipe", "-c:v", "pgm", "-"],
        capture_output=True, check=True).stdout
    table = subprocess.run(
        ["tesseract", "-", "-", "--psm", "11", "-c", "tessedit_create_tsv=1"],
        input=picture, capture_output=True, check=True).stdout.decode()
    lines = {}
    for row in table.splitlines()[1:]:
        cells = row.split("\t")
        if len(cells) == 12 and cells[11].strip():
            lines.setdefault(tuple(cells[1:5]), []).append((cells[11], *map(int, cells[6:10])))
    for words in lines.values():
        line = " ".join(word[0] for word in words)
        if not want:
            print(words[0][1] // LARGER + x0, words[0][2] // LARGER + y0, line)
            continue
        hit = re.search(want, line)
        if not hit:
            continue
        at, fits = 0, []
        for word in words:
            if at < hit.end() and at + len(word[0]) > hit.start():
                fits.append(word)
            at += len(word[0]) + 1
        across = min(w[1] for w in fits) + max(w[1] + w[3] for w in fits)
        down = min(w[2] for w in fits) + max(w[2] + w[4] for w in fits)
        print(across // (2 * LARGER) + x0, down // (2 * LARGER) + y0)
        sys.exit()
    if not want:
        break
sys.exit(bool(want))
