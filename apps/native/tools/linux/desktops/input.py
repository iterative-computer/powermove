#!/usr/bin/env python3
"""The mouse, touchpad and keyboard of a desktop without devices.

    input.py gnome|kde <fifo>

reads one command a line from the fifo until nobody has it open:

    move <x> <y>          the pointer, in the screen's points
    press|release [left|right|middle]
    wheel <notches>       down, or up when negative
    swipe <dx> <dy>       two fingers on a touchpad, in points, then let go
    down|up <keysym>      a key, by X's name for it

GNOME takes them through Mutter's remote desktop, KWin through its fake input
(which it allows whoever's desktop file asks).
"""
import os
import socket
import struct
import subprocess
import sys
import time

BUTTONS = {"left": 0x110, "right": 0x111, "middle": 0x112}


class Gnome:
    def __init__(self):
        import dbus
        bus = dbus.SessionBus()
        self.dbus = dbus

        def ask(name, path, interface):
            return dbus.Interface(bus.get_object(name, path), interface)

        remote, cast = "org.gnome.Mutter.RemoteDesktop", "org.gnome.Mutter.ScreenCast"
        path = ask(remote, "/org/gnome/Mutter/RemoteDesktop", remote).CreateSession()
        self.session = ask(remote, path, remote + ".Session")
        ident = ask(remote, path, "org.freedesktop.DBus.Properties").Get(remote + ".Session", "SessionId")
        path = ask(cast, "/org/gnome/Mutter/ScreenCast", cast).CreateSession({"remote-desktop-session-id": ident})
        cast = ask(cast, path, cast + ".Session")
        config = ask("org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig", "org.gnome.Mutter.DisplayConfig")
        # A stream for each screen: the pointer's place is told within one, in
        # the screen's pixels.
        self.screens = []
        _, monitors, logical, _ = config.GetCurrentState()
        sizes = {m[0][0]: next(mode[1:3] for mode in m[1] if mode[6].get("is-current")) for m in monitors
                 if any(mode[6].get("is-current") for mode in m[1])}
        for left, top, scale, _, _, shown, _ in logical:
            stream = cast.RecordMonitor(shown[0][0], dbus.Dictionary({}, signature="sv"))
            wide, high = sizes[shown[0][0]]
            self.screens.append((left, top, left + wide / scale, top + high / scale, float(scale), stream))
        self.session.Start()
        # A seat has a mouse and a keyboard only once they were used: the first
        # press would be lost on a program that is just told of them.
        self.move(5, 500)
        for down in True, False:
            self.key("Shift_L", down)

    def move(self, x, y):
        x, y = float(x), float(y)
        on = [s for s in self.screens if s[0] <= x < s[2] and s[1] <= y < s[3]] or self.screens
        left, top, _, _, scale, stream = on[0]
        self.session.NotifyPointerMotionAbsolute(stream, (x - left) * scale, (y - top) * scale)

    def button(self, button, down):
        self.session.NotifyPointerButton(self.dbus.Int32(BUTTONS[button]), down)

    def wheel(self, notches):
        for _ in range(abs(notches)):
            self.session.NotifyPointerAxisDiscrete(self.dbus.UInt32(0), self.dbus.Int32(1 if notches > 0 else -1))

    def swipe(self, dx, dy):
        finger, finish = 4, 1
        for _ in range(10):
            self.session.NotifyPointerAxis(dx / 10, dy / 10, self.dbus.UInt32(finger))
            time.sleep(0.016)
        self.session.NotifyPointerAxis(0.0, 0.0, self.dbus.UInt32(finger | finish))

    def key(self, name, down):
        self.session.NotifyKeyboardKeysym(self.dbus.UInt32(keysym(name)), down)


def keysym(name):
    """X's number for the key's name."""
    import ctypes
    import ctypes.util
    xkb = ctypes.CDLL(ctypes.util.find_library("xkbcommon") or "libxkbcommon.so.0")
    return xkb.xkb_keysym_from_name(name.encode(), 0)


# The evdev codes of a US keyboard, and which keysyms need Shift.
ROWS = {2: "1234567890-=", 16: "qwertyuiop[]", 30: "asdfghjkl;'`", 43: "\\zxcvbnm,./"}
NAMED = {
    "Escape": 1, "BackSpace": 14, "Tab": 15, "Return": 28, "Control_L": 29, "Shift_L": 42, "Alt_L": 56,
    "space": 57, "F1": 59, "F2": 60, "F4": 62, "F5": 63, "F6": 64, "F10": 68, "F11": 87, "F12": 88, "Home": 102, "Up": 103,
    "Prior": 104, "Left": 105, "Right": 106, "End": 107, "Down": 108, "Next": 109, "Insert": 110, "Delete": 111,
    "Super_L": 125, "minus": 12, "equal": 13, "bracketleft": 26, "bracketright": 27, "semicolon": 39, "apostrophe": 40,
    "grave": 41, "backslash": 43, "comma": 51, "period": 52, "slash": 53,
}


class Kde:
    def __init__(self):
        self.wayland = socket.socket(socket.AF_UNIX)
        self.wayland.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
        self.ask(1, 1, struct.pack("=I", 2))  # wl_display.get_registry
        self.ask(1, 0, struct.pack("=I", 3))  # wl_display.sync
        data, found = b"", None
        while found is None:
            data += self.wayland.recv(65536)
            while len(data) >= 8:
                target, opcode, size = struct.unpack("=IHH", data[:8])
                if len(data) < size:
                    break
                body, data = data[8:size], data[size:]
                if target == 2 and opcode == 0:
                    name, length = struct.unpack("=II", body[:8])
                    if body[8:8 + length - 1] == b"org_kde_kwin_fake_input":
                        found = name, struct.unpack("=I", body[-4:])[0]
                elif target == 3:
                    found = found or sys.exit("KWin offers no fake input")
        name, version = found
        interface = self.text("org_kde_kwin_fake_input")
        self.ask(2, 0, struct.pack("=I", name) + interface + struct.pack("=II", min(version, 4), 4))
        self.ask(4, 0, self.text("powermove") + self.text("tests"))

    @staticmethod
    def text(value):
        raw = value.encode() + b"\0"
        return struct.pack("=I", len(raw)) + raw.ljust((len(raw) + 3) & ~3, b"\0")

    def ask(self, target, opcode, body):
        self.wayland.sendall(struct.pack("=IHH", target, opcode, 8 + len(body)) + body)

    @staticmethod
    def fixed(value):
        return int(float(value) * 256)

    def move(self, x, y):
        self.ask(4, 9, struct.pack("=ii", self.fixed(x), self.fixed(y)))

    def button(self, button, down):
        self.ask(4, 2, struct.pack("=II", BUTTONS[button], int(down)))

    def wheel(self, notches):
        for _ in range(abs(notches)):
            self.ask(4, 3, struct.pack("=Ii", 0, self.fixed(15 if notches > 0 else -15)))
            time.sleep(0.03)

    def swipe(self, dx, dy):
        for _ in range(10):
            for axis, far in ((0, dy), (1, dx)):
                if far:
                    self.ask(4, 3, struct.pack("=Ii", axis, self.fixed(far / 10)))
            time.sleep(0.016)

    def key(self, name, down):
        code = NAMED.get(name)
        if code is None:
            code = next(row + keys.index(name.lower()) for row, keys in ROWS.items() if name.lower() in keys)
        self.ask(4, 10, struct.pack("=II", code, int(down)))


hands = {"gnome": Gnome, "kde": Kde}[sys.argv[1]]()
with open(sys.argv[2], "r") as commands:
    for line in commands:
        what, *rest = line.split()
        if what == "move":
            hands.move(*rest)
        elif what in ("press", "release"):
            hands.button(rest[0] if rest else "left", what == "press")
        elif what == "wheel":
            hands.wheel(int(rest[0]))
        elif what == "swipe":
            hands.swipe(float(rest[0]), float(rest[1]))
        elif what in ("down", "up"):
            hands.key(rest[0], what == "down")
