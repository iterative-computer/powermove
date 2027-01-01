#!/usr/bin/env python3
"""scale.py <factor|off> [<factor|off>]: GNOME's screens, side by side, each at
this scale, or switched off as if it were unplugged. It offers only those that
give the screen whole points."""
import sys

import dbus

name = "org.gnome.Mutter.DisplayConfig"
config = dbus.Interface(dbus.SessionBus().get_object(name, "/org/gnome/Mutter/DisplayConfig"), name)
serial, monitors, _, _ = config.GetCurrentState()
logical, left = [], 0
for ((connector, *_), modes, _), wanted in zip(sorted(monitors), sys.argv[1:]):
    if wanted == "off":
        continue
    mode = next(mode for mode in modes if mode[6].get("is-preferred") or mode[6].get("is-current"))
    scale = min(mode[5], key=lambda offered: abs(offered - float(wanted)))
    if abs(scale - float(wanted)) > 0.01:
        sys.exit(f"{mode[1]}x{mode[2]} has no scale {wanted}, only {[round(s, 2) for s in mode[5]]}")
    monitor = (connector, mode[0], dbus.Dictionary({}, signature="sv"))
    logical.append(dbus.Struct((left, 0, scale, dbus.UInt32(0), not logical, [monitor]), signature="iiduba(ssa{sv})"))
    left += round(mode[1] / scale)
config.ApplyMonitorsConfig(serial, dbus.UInt32(1), logical, dbus.Dictionary({}, signature="sv"))
