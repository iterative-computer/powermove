#!/usr/bin/env python3
"""x_windows.py: an X window manager's windows, a line each, without their shadows."""
from Xlib import X, display

screen = display.Display()
root = screen.screen().root


def read(window, name):
    said = window.get_full_property(screen.intern_atom(name), X.AnyPropertyType)
    return list(said.value) if said else []


active = read(root, "_NET_ACTIVE_WINDOW")
for ident in read(root, "_NET_CLIENT_LIST_STACKING") or read(root, "_NET_CLIENT_LIST"):
    window = screen.create_resource_object("window", ident)
    states = [screen.get_atom_name(state).removeprefix("_NET_WM_STATE_") for state in read(window, "_NET_WM_STATE")]
    size, place = window.get_geometry(), window.translate_coords(root, 0, 0)
    left, right, top, bottom = read(window, "_GTK_FRAME_EXTENTS") or (0, 0, 0, 0)
    print(-place.x + left, -place.y + top, size.width - left - right, size.height - top - bottom,
          (window.get_wm_class() or "-")[-1], bytes(read(window, "_NET_WM_NAME")).decode(),
          f"max={'MAXIMIZED_VERT' in states and 'MAXIMIZED_HORZ' in states}".lower(), f"full={'FULLSCREEN' in states}".lower(),
          f"min={'HIDDEN' in states}".lower(), f"focus={ident in active}".lower())
