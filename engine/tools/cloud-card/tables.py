"""The numbers every card is asked, and how two cards' answers differ.

  tables.py ask FILE                the million inputs for sin
  tables.py compare NAME=DIR ...    each pair of cards, as JSON
"""
import array, itertools, json, math, struct, sys

COUNT = 1 << 20
QUARTER = COUNT // 4
# Every input is exact in 32 bits, so all cards get the same ones. The noise formula asks sin up to 225 000.
RANGES = [("up to 8", 2.0 ** -14), ("up to 2 048", 2.0 ** -6), ("up to 262 144", 2.0)]
RANGES = [(name, [(i - QUARTER // 2) * step for i in range(QUARTER)]) for name, step in RANGES]
RANGES.append(("all sizes, 1e-7 to 3e9", list(array.array("f", struct.pack(f"<{QUARTER}I", *(0x34000000 + i * 1744 for i in range(QUARTER)))))))


def read(path):
    values = array.array("f")
    with open(path, "rb") as f:
        values.fromfile(f, COUNT)
    return values


def steps(values):
    """Each number's place among all 32-bit numbers: neighbours are 1 apart."""
    return [i if i >= 0 else -(i & 0x7FFFFFFF) for i in array.array("i", values.tobytes())]


def compare(a, b, start=0, stop=COUNT):
    a, b = a[start:stop], b[start:stop]
    apart = sorted(abs(x - y) for x, y in zip(steps(a), steps(b)))
    by = sorted(abs(x - y) for x, y in zip(a, b))
    n = len(by)
    return {"equal": apart.count(0) / n, "one_step": sum(s <= 1 for s in apart) / n, "steps_99": apart[n * 99 // 100],
            "steps_most": apart[-1], "off_most": by[-1],
            "seen": sum(x > 1 / 255 for x in by) / n, "far": sum(x > 0.1 for x in by) / n}


def cards(named):
    asked = [x for _, inputs in RANGES for x in inputs]
    answers = {name: {what: read(f"{folder}/{what}.f32") for what in ("sin", "dot", "hash", "fused")} for name, folder in named}
    grid = [(i % 1024 - 512, i // 1024 - 512) for i in range(COUNT)]
    f32 = lambda values: array.array("f", values)
    kx, ky, big = f32([127.1, 311.7, 43758.5453])
    dot = f32(f32([x * kx])[0] + y * ky for x, y in grid)  # one rounding for the second half, as Apple's cards do it
    noise = f32(v * big for v in f32(map(math.sin, dot)))
    answers["exact"] = {"sin": f32(map(math.sin, asked)), "dot": dot, "hash": f32(v - math.floor(v) for v in noise)}
    answers["exact"]["fused"] = answers["exact"]["hash"]
    pairs = []
    for one, other in itertools.combinations(answers, 2):
        a, b = answers[one], answers[other]
        rows = {f"sin, {name}": compare(a["sin"], b["sin"], i * QUARTER, (i + 1) * QUARTER) for i, (name, _) in enumerate(RANGES)}
        rows["dot"] = compare(a["dot"], b["dot"])
        rows["noise"] = compare(a["hash"], b["hash"])
        rows["noise, dot rounded once"] = compare(a["fused"], b["fused"])
        pairs.append({"a": one, "b": other, "rows": rows})
    return pairs


if __name__ == "__main__":
    if sys.argv[1:2] == ["ask"] and len(sys.argv) == 3:
        with open(sys.argv[2], "wb") as f:
            for _, inputs in RANGES:
                array.array("f", inputs).tofile(f)
    elif sys.argv[1:2] == ["compare"] and len(sys.argv) > 2:
        json.dump(cards([a.split("=", 1) for a in sys.argv[2:]]), sys.stdout)
    else:
        sys.exit(__doc__)
