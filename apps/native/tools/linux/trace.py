#!/usr/bin/env python3
"""Names the calls in a crash log of a packed Linux build.

trace.py <Powermove-debug of the same build> <last-panic.log, crash-….log or event.json>

The event is one that arrived at PostHog (docs/telemetry.md): an `$exception`
or a `hang`, as JSON.

Needs addr2line (binutils), which takes some minutes over a program this big.
The log lies in the profile under diagnostics/ or crashes/; its `build=` names
the build.
"""
import json
from pathlib import Path
import re
import subprocess
import sys

debug, log = map(Path, sys.argv[1:])
text = log.read_text()


def name(addresses):
    """Each address with the calls inlined there, by its place in the program."""
    addresses = list(dict.fromkeys(addresses))
    named = subprocess.run(
        ["addr2line", "-e", debug / "powermove-native.bin.debug", "-apfCi", *map(hex, addresses)],
        check=True, capture_output=True, text=True).stdout
    # Each address, then the calls inlined there on lines of their own.
    return dict(zip(addresses, re.split(r"^(?=0x)", named, flags=re.M)[1:]))


if log.suffix == ".json":
    event = json.loads(text)
    event = event.get("properties", event)
    if "$exception_list" in event:
        calls = event["$exception_list"][0]["stacktrace"]["frames"][::-1]
        calls = [int(c["instruction_addr"], 16) - int(c["image_addr"], 16) if "image_addr" in c else c["function"]
                 for c in calls]
    else:
        calls = [int(c.split("+")[1], 16) if c.startswith("powermove+") else c for c in event["stack"]]
    # An event doesn't say which of its addresses is exact: all but the first
    # come after their call.
    calls = [c - 1 if i and isinstance(c, int) else c for i, c in enumerate(calls)]
    names = name([c for c in calls if isinstance(c, int)])
    for call in calls:
        print(names[call] if isinstance(call, int) else call + "\n", end="")
    sys.exit()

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


names = name(a - start for a in frames if a > start and not library(a))
print(head, end="")
for address in frames:
    if found := library(address):
        print(f"{found[0]} + {found[1]:#x}")
    elif "?? ??:0" not in (call := names.get(address - start, "?? ??:0")):
        # What is left lies in the system's libraries, which a panic's log doesn't list.
        print(call, end="")
