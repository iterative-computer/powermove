#!/usr/bin/env python3
"""A virtual pointer for the desktop, spoken straight over the Wayland socket.

    pointer.py hold             stays connected until it is stopped
    pointer.py move <x> <y>     goes there, in the screen's points
    pointer.py wheel <notches>  turns the wheel: down, or up when negative
    pointer.py pull <dx> <dy>   from where it is, with the button down, as a hand does

A desktop without devices has no pointer to give to a window, and sway's own
`seat - cursor` then moves one that no window hears of; so one is held. Sway's
wheel buttons count a hundred-and-twentieth of a notch, so the wheel is here. Nor
does a window hear of sway's `cursor set` while a button is down.
"""
import os
import signal
import socket
import struct
import sys
import time

DISPLAY, REGISTRY, MANAGER, POINTER, DONE = 1, 2, 3, 4, 5
WHEEL, VERTICAL = 0, 0


def request(target, opcode, body):
    return struct.pack("=IHH", target, opcode, 8 + len(body)) + body


def text(value):
    raw = value.encode() + b"\0"
    return struct.pack("=I", len(raw)) + raw.ljust((len(raw) + 3) & ~3, b"\0")


wayland = socket.socket(socket.AF_UNIX)
wayland.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
wayland.sendall(request(DISPLAY, 1, struct.pack("=I", REGISTRY)))

interface = "zwlr_virtual_pointer_manager_v1"
data = b""
while True:
    data += wayland.recv(65536)
    at = data.find(interface.encode() + b"\0")
    if at >= 0:
        # wl_registry.global: the name's number stands before the text's length.
        name = struct.unpack_from("=I", data, at - 8)[0]
        break
wayland.sendall(
    request(REGISTRY, 0, struct.pack("=I", name) + text(interface) + struct.pack("=II", 1, MANAGER))
    + request(MANAGER, 0, struct.pack("=II", 0, POINTER))
)
if sys.argv[1] == "hold":
    signal.pause()

if sys.argv[1] == "move":
    scale = float(os.environ.get("PM_SCALE") or 1)
    screen = [int(n) for n in (os.environ.get("PM_SCREEN") or "1600x1000").split("x")]
    place = [round(float(n) * scale) for n in sys.argv[2:4]]
    wayland.sendall(
        request(POINTER, 1, struct.pack("=5I", 0, *place, *screen))  # motion_absolute
        + request(POINTER, 4, b"")  # frame
    )
notches = int(sys.argv[2]) if sys.argv[1] == "wheel" else 0
step = 1 if notches > 0 else -1
for _ in range(abs(notches)):
    wayland.sendall(
        request(POINTER, 5, struct.pack("=I", WHEEL))  # axis_source
        + request(POINTER, 7, struct.pack("=IIii", 0, VERTICAL, step * 15 * 256, step))  # axis_discrete
        + request(POINTER, 4, b"")  # frame
    )
if sys.argv[1] == "pull":
    steps, left = 24, 0x110
    moved = [round(float(n) * 256 / steps) for n in sys.argv[2:4]]

    def now():
        return int(time.monotonic() * 1000) & 0xFFFFFFFF

    def act(body, rest):
        wayland.sendall(body + request(POINTER, 4, b""))  # frame
        time.sleep(rest)

    time.sleep(0.2)
    act(request(POINTER, 2, struct.pack("=3I", now(), left, 1)), 0.15)  # button
    for _ in range(steps):
        act(request(POINTER, 0, struct.pack("=Iii", now(), *moved)), 0.03)  # motion
    time.sleep(0.3)
    act(request(POINTER, 2, struct.pack("=3I", now(), left, 0)), 0.2)
# wl_display.sync: the compositor has read it all when it answers.
wayland.sendall(request(DISPLAY, 0, struct.pack("=I", DONE)))
data = b""
while struct.pack("=IHH", DONE, 0, 12) not in data:
    data += wayland.recv(65536)
