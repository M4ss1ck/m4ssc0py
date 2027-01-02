# Installed by m4ssc0py. Turn it off in m4ssc0py's settings, or delete this file.
"""Adds "Paste with m4ssc0py" to the right-click menu of folders in Caja."""

import os

from gi.repository import Caja, Gio, GLib, GObject

LAUNCHER = os.path.join(GLib.get_user_data_dir(), "m4ssc0py", "paste")


def paste(_item, uri):
    try:
        Gio.Subprocess.new([LAUNCHER, "--notify", "--paste-into", uri], Gio.SubprocessFlags.NONE)
    except GLib.Error as error:
        print("m4ssc0py:", error.message)


class M4ssc0pyMenu(GObject.GObject, Caja.MenuProvider):
    def get_background_items(self, window, folder):
        if not folder.get_uri().startswith("file://") or not os.access(LAUNCHER, os.X_OK):
            return []
        item = Caja.MenuItem(
            name="M4ssc0py::paste",
            label="Paste with m4ssc0py",
            tip="Copy or move the files on the clipboard here",
            icon="edit-paste",
        )
        item.connect("activate", paste, folder.get_uri())
        return [item]
