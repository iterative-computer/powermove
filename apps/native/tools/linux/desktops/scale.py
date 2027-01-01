#!/usr/bin/env python3
"""scale.py <factor>: GNOME's one monitor at this scale, or the nearest it offers."""
import sys

import dbus

name = "org.gnome.Mutter.DisplayConfig"
config = dbus.Interface(dbus.SessionBus().get_object(name, "/org/gnome/Mutter/DisplayConfig"), name)
serial, monitors, _, _ = config.GetCurrentState()
(connector, *_), modes, _ = monitors[0]
mode = next(mode for mode in modes if mode[6].get("is-current"))
scale = min(mode[5], key=lambda offered: abs(offered - float(sys.argv[1])))
monitor = (connector, mode[0], dbus.Dictionary({}, signature="sv"))
logical = dbus.Struct((0, 0, scale, dbus.UInt32(0), True, [monitor]), signature="iiduba(ssa{sv})")
config.ApplyMonitorsConfig(serial, dbus.UInt32(1), [logical], dbus.Dictionary({}, signature="sv"))
print(f"scale {float(scale):.4}")
