#!/usr/bin/env python3
"""Names the calls in a crash log of a packed Linux build.

trace.py <Powermove-debug of the same build> <last-panic.log>

Needs addr2line (binutils), which takes some minutes over a program this big. The log lies in the profile under diagnostics/;
its `build=` names the build.
"""
from pathlib import Path
import re
import subprocess
import sys

debug, log = map(Path, sys.argv[1:])
text = log.read_text()
head, last = text[text.rindex("=== panic "):].split("backtrace:\n", 1)
start = int(re.search(r"^program at (0x[0-9a-f]+)", last, re.M)[1], 16)
# A frame holds the address after its call.
frames = [int(a, 16) - start - 1 for a in re.findall(r"^ *\d+: +(0x[0-9a-f]+) ", last, re.M)]
names = subprocess.run(
    ["addr2line", "-e", debug / "powermove-native.bin.debug", "-apfCi", *(hex(a) for a in frames if a > 0)],
    check=True, capture_output=True, text=True).stdout
# The rest lie in the system's libraries.
print(head + "".join(line for line in names.splitlines(True) if "?? ??:0" not in line), end="")
