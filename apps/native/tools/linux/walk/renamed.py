#!/usr/bin/env python3
"""A copy of a saved project under another name: renamed.py <from.pmv> <to.pmv>.

The tab shows the name inside the file, which is the new file's name after this.
The name keeps its room in the document, so nothing else moves. Prints the name
it had."""
import hashlib
import json
import pathlib
import re
import struct
import sys

source, target = map(pathlib.Path, sys.argv[1:])
body = source.read_bytes()
head, footer = body[:-64], body[-64:]
assert footer[:8] == b"PMV4END\n"
at, size = struct.unpack("<dI", footer[8:20])
index = json.loads(head[int(at) : int(at) + size])
start, length = int(index["document"]["offset"]), int(index["document"]["length"])
document = head[start : start + length]
name = json.loads(document)["proj"]["name"]
old = json.dumps(name, ensure_ascii=False).encode()
new = json.dumps(target.stem).encode().ljust(len(old))
# A layer can have the project's name: the right one is the one that changes it.
for found in re.finditer(rb'(?<="name":)' + re.escape(old), document):
    renamed = document[: found.start()] + new + document[found.end() :]
    if len(new) == len(old) and json.loads(renamed)["proj"]["name"] == target.stem:
        break
else:
    sys.exit(f"{source} has no room for the name {target.stem}")
written = head[int(at) : int(at) + size].replace(
    index["document"]["sha256"].encode(), hashlib.sha256(renamed).hexdigest().encode()
)
target.write_bytes(
    head[:start] + renamed + head[start + length : int(at)] + written + footer[:32] + hashlib.sha256(written).digest()
)
target.chmod(0o600)
print(name)
