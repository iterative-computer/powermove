#!/usr/bin/env python3
"""kwin_windows.py [class [x y]]: KWin's windows, a line each, and brings that
class's to the front, or there. A script of KWin's own does it."""
import json
import sys
import tempfile

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
loop = GLib.MainLoop()
ours = dbus.service.BusName("powermove.windows", bus)


class Ear(dbus.service.Object):
    @dbus.service.method("powermove.windows", in_signature="s")
    def tell(self, said):
        print(said)
        loop.quit()


ear = Ear(bus, "/")
script = """
const all = workspace.windowList ? workspace.windowList() : workspace.clientList();
const wanted = all.filter(w => w.resourceClass == WANTED).pop();
if (wanted) { wanted.minimized = false; if (workspace.windowList) workspace.activeWindow = wanted; else workspace.activeClient = wanted; }
if (wanted && PLACE) { const r = wanted.frameGeometry; wanted.frameGeometry = {x: PLACE[0], y: PLACE[1], width: r.width, height: r.height}; }
const active = workspace.activeWindow || workspace.activeClient;
callDBus("powermove.windows", "/", "powermove.windows", "tell", all.filter(w => w.normalWindow || w.dialog).map(w => {
  const r = w.frameGeometry;
  return [r.x, r.y, r.width, r.height, w.resourceClass, w.caption, "max=" + w.maximizeMode,
    "full=" + w.fullScreen, "min=" + w.minimized, "focus=" + (w === active), "file=" + w.desktopFileName].join(" ");
}).join("\\n"));
""".replace("WANTED", json.dumps((sys.argv + [""])[1])).replace("PLACE", json.dumps([int(at) for at in sys.argv[2:4]] or None))
with tempfile.NamedTemporaryFile("w", suffix=".js") as file:
    file.write(script)
    file.flush()
    scripting = dbus.Interface(bus.get_object("org.kde.KWin", "/Scripting"), "org.kde.kwin.Scripting")
    number = scripting.loadScript(file.name, file.name, signature="ss")
    for path in (f"/Scripting/Script{number}", f"/{number}"):
        try:
            dbus.Interface(bus.get_object("org.kde.KWin", path), "org.kde.kwin.Script").run()
            break
        except dbus.DBusException:
            continue
    GLib.timeout_add_seconds(5, loop.quit)
    loop.run()
    scripting.unloadScript(file.name)
