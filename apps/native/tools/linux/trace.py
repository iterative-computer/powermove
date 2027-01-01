#!/usr/bin/env python3
"""Names the calls in a crash log of a packed Linux build.

trace.py <Powermove-debug of the same build> <last-panic.log or crash-….log>

Needs addr2line (binutils), which takes some minutes over a program this big.
The log lies in the profile under diagnostics/ or crashes/; its `build=` names
the build.
"""
from pathlib import Path
import re
import subprocess
import sys

debug, log = map(Path, sys.argv[1:])
text = log.read_text()
head, last = re.split(r"^(?==== (?:panic|crash) )", text, flags=re.M)[-1].split("backtrace:\n", 1)
head, _, loaded = head.partition("libraries:\n")
start = int(re.search(r"^program at (0x[0-9a-f]+)", last, re.M)[1], 16)
crashed = re.search(r"^crashed at (0x[0-9a-f]+)", last, re.M)
libraries = [(int(a, 16), int(b, 16), name) for a, b, name in re.findall(r"^(\S+)-(\S+) (.+)$", loaded, re.M)]
# A frame holds the address after its call, but where it crashed is exact.
frames = [int(a, 16) for a in re.findall(r"^ *\d+: +(0x[0-9a-f]+)\b", last, re.M)]
frames = [a - (crashed is None or a != int(crashed[1], 16)) for a in frames]


def library(address):
    return next(((name, address - a) for a, b, name in libraries if a <= address < b and a != start), None)


own = list(dict.fromkeys(a - start for a in frames if a > start and not library(a)))
named = subprocess.run(
    ["addr2line", "-e", debug / "powermove-native.bin.debug", "-apfCi", *map(hex, own)],
    check=True, capture_output=True, text=True).stdout
# Each address, then the calls inlined there on lines of their own.
names = dict(zip(own, re.split(r"^(?=0x)", named, flags=re.M)[1:]))
print(head, end="")
for address in frames:
    if found := library(address):
        print(f"{found[0]} + {found[1]:#x}")
    elif "?? ??:0" not in (name := names.get(address - start, "?? ??:0")):
        # What is left lies in the system's libraries, which a panic's log doesn't list.
        print(name, end="")
