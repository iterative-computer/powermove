"""still-tiles.heic: 100×70 in two by two tiles of 64, each of one colour, in
Display P3, to be turned a quarter clockwise, with a brighter rendition named
beside it (`tmap`), as a phone writes it. Needs ffmpeg with libx265."""
import os, struct, subprocess

here = os.path.dirname(os.path.abspath(__file__))
COLOURS = ["C03030", "30A040", "3040C0", "D0D0D0"]


def box(kind, *parts, full=None):
    body = (b"" if full is None else struct.pack(">I", full)) + b"".join(parts)
    return struct.pack(">I4s", len(body) + 8, kind) + body


def tile(colour):
    out = subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"color=0x{colour}:64x64,format=gbrp",
         "-vf", "scale=out_color_matrix=bt601:out_range=pc,format=yuvj420p", "-frames:v", "1",
         "-c:v", "libx265", "-x265-params", "log-level=none:info=0:range=full:colormatrix=smpte170m:crf=4",
         "-f", "hevc", "-"], check=True, capture_output=True).stdout
    return [nal.rstrip(b"\0") for nal in out.split(b"\0\0\1")[1:]]


def config(nals):
    sets = [(k, [n for n in nals if n[0] >> 1 & 63 == k]) for k in (32, 33, 34)]
    profile = sets[1][1][0][3:15]
    head = b"\1" + profile + b"\xf0\0\xfc\xfd\xf8\xf8\0\0\x0f" + bytes([len(sets)])
    return head + b"".join(
        bytes([0x80 | k]) + struct.pack(">H", len(ns)) + b"".join(struct.pack(">H", len(n)) + n for n in ns)
        for k, ns in sets)


tiles = [tile(c) for c in COLOURS]
avif = open(os.path.join(here, "still-avif-icc-p3-alpha.avif"), "rb").read()
at = avif.index(b"colrprof")
profile = avif[at + 8 : at - 4 + struct.unpack(">I", avif[at - 4 : at])[0]]
data = [b"".join(struct.pack(">I", len(n)) + n for n in t if n[0] >> 1 & 63 < 32) for t in tiles]
data += [struct.pack(">BBBBHH", 0, 0, 1, 1, 100, 70), b"\0"]
kinds = [b"hvc1"] * 4 + [b"grid", b"tmap"]
properties = [
    box(b"hvcC", config(tiles[0])), box(b"ispe", struct.pack(">II", 64, 64), full=0),
    box(b"ispe", struct.pack(">II", 100, 70), full=0), box(b"colr", b"prof", profile), box(b"irot", b"\3"),
]
of = {i: [0x81, 2, 4] for i in range(1, 5)} | {5: [3, 4, 0x85]}


def meta(start):
    places, offset = [], start
    for i, d in enumerate(data):
        places.append(struct.pack(">HHHII", i + 1, 0, 1, offset, len(d)))
        offset += len(d)
    return box(
        b"meta",
        box(b"hdlr", struct.pack(">I4s12x", 0, b"pict"), b"\0", full=0),
        box(b"pitm", struct.pack(">H", 5), full=0),
        box(b"iloc", b"\x44\0", struct.pack(">H", len(data)), *places, full=0),
        box(b"iinf", struct.pack(">H", len(data)),
            *(box(b"infe", struct.pack(">HH4s", i + 1, 0, k), b"\0", full=2 << 24) for i, k in enumerate(kinds)), full=0),
        box(b"iref", box(b"dimg", struct.pack(">HH4H", 5, 4, 1, 2, 3, 4)), box(b"dimg", struct.pack(">HHH", 6, 1, 5)), full=0),
        box(b"iprp", box(b"ipco", *properties),
            box(b"ipma", struct.pack(">I", len(of)), *(struct.pack(">HB", i, len(p)) + bytes(p) for i, p in of.items()), full=0)),
        full=0)


head = box(b"ftyp", b"heic", b"\0\0\0\0", b"mif1heic")
size = len(head) + len(meta(0)) + 8
with open(os.path.join(here, "still-tiles.heic"), "wb") as out:
    out.write(head + meta(size) + box(b"mdat", *data))
