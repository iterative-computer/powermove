#!/usr/bin/env python3
"""kwin_shot.py <file.png>: the whole of KWin's screen with the pointer."""
import os
import sys
import threading

import dbus
from PIL import Image

name = "org.kde.KWin.ScreenShot2"
bus = dbus.SessionBus()
ours, theirs = os.pipe()
parts = []


def drain():
    while part := os.read(ours, 1 << 20):
        parts.append(part)


reader = threading.Thread(target=drain, daemon=True)
reader.start()
options = dbus.Dictionary({"include-cursor": True, "native-resolution": True}, signature="sv")
for what in "CaptureWorkspace", "CaptureActiveScreen":  # Plasma 5.27 has only the second.
    try:
        facts = bus.call_blocking("org.kde.KWin", "/org/kde/KWin/ScreenShot2", name, what, "a{sv}h",
                                  (options, dbus.types.UnixFd(theirs)))
        break
    except dbus.DBusException as error:
        print(error, file=sys.stderr)
os.close(theirs)
reader.join()
size = int(facts["width"]), int(facts["height"])
order = "RGBA" if int(facts["format"]) in (16, 17, 18) else "BGRA"  # QImage's numbers; Plasma 6 has the first.
Image.frombuffer("RGBA", size, b"".join(parts), "raw", order, int(facts["stride"]), 1).convert("RGB").save(sys.argv[1])
