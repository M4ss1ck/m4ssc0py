# Installed by m4ssc0py. Turn it off in m4ssc0py's settings, or delete this file.
"""Sends Ctrl+V of copied or cut files in @FM@ to m4ssc0py.

@FM@ asks extensions for a widget to show above every folder it opens. This one answers with
an empty, hidden widget named after the folder, which later tells which folder a tab or split
pane shows. The same call gives access to the window, where Ctrl+V is caught before @FM@ sees
it. If m4ssc0py is missing or refuses, the same key press is handed back to @FM@.
"""

import os

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import @FM@ as FileManager  # noqa: E402
from gi.repository import Gdk, Gio, GLib, GObject, Gtk  # noqa: E402

LAUNCHER = os.path.join(GLib.get_user_data_dir(), "m4ssc0py", "paste")
MARK = "m4ssc0py:"
COPIED_FILES = ("x-special/gnome-copied-files", "x-special/mate-copied-files")

windows = set()
reading = set()  # folders whose paste is waiting for the clipboard
pending = set()  # folders and files that m4ssc0py is answering for
replaying = False


def is_paste(event):
    if event.state & Gtk.accelerator_get_default_mod_mask() != Gdk.ModifierType.CONTROL_MASK:
        return False
    if event.keyval in (Gdk.KEY_v, Gdk.KEY_V):
        return True
    # Keyboards with another alphabet: what the same key gives in the first layout. Layouts
    # with Latin letters in other places, such as Dvorak, must not match by position.
    if Gdk.keyval_to_unicode(event.keyval) < 0x250:
        return False
    keymap = Gdk.Keymap.get_for_display(Gdk.Display.get_default())
    found = keymap.translate_keyboard_state(event.hardware_keycode, Gdk.ModifierType(0), 0)
    return bool(found[0]) and found[1] == Gdk.KEY_v


def marked_folder(widget, depth=5):
    """The folder named by a mark inside this widget. The depth covers how Nemo and Caja wrap it."""
    if widget.get_name().startswith(MARK):
        return widget.get_name()[len(MARK):]
    if depth and isinstance(widget, Gtk.Container):
        for child in widget.get_children():
            uri = marked_folder(child, depth - 1)
            if uri:
                return uri
    return None


def focused_folder(window):
    """The link of the folder that has the keyboard, or None for text fields and side panes."""
    widget = window.get_focus()
    if widget is None or isinstance(widget, (Gtk.Editable, Gtk.TextView)):
        return None
    # Tabs are pages of a notebook. Going past it would find the folder of another tab.
    while widget is not None and not isinstance(widget, Gtk.Notebook):
        uri = marked_folder(widget)
        if uri:
            if uri.startswith("x-nemo-desktop:") or uri.startswith("x-caja-desktop:"):
                path = GLib.get_user_special_dir(GLib.UserDirectory.DIRECTORY_DESKTOP)
                return GLib.filename_to_uri(path, None) if path else None
            return uri if uri.startswith("file://") else None
        widget = widget.get_parent()
    return None


def copied_files():
    clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
    for kind in COPIED_FILES:
        contents = clipboard.wait_for_contents(Gdk.Atom.intern(kind, False))
        if contents and contents.get_data():
            return contents.get_data()
    return None


def forget_cut(data):
    """A cut can be pasted once. Leaves the clipboard alone if it has changed since."""
    if data.startswith(b"cut") and copied_files() == data:
        clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        # Only the owner can empty it, so take it first.
        clipboard.set_text("", -1)
        clipboard.clear()


def paste_normally(window, event, uri):
    global replaying
    if focused_folder(window) != uri:
        # Another folder is open now, and a normal paste would land there.
        note = ["notify-send", "-a", "m4ssc0py", "Nothing was pasted",
                "m4ssc0py did not take the files. Press Ctrl+V again."]
        try:
            Gio.Subprocess.new(note, Gio.SubprocessFlags.NONE)
        except GLib.Error:
            pass
        return
    replaying = True
    try:
        Gtk.main_do_event(event)
    finally:
        replaying = False


def on_key(window, event):
    if replaying or not is_paste(event):
        return False
    uri = focused_folder(window)
    if uri is None:
        return False
    if not os.access(LAUNCHER, os.X_OK):
        return False
    if uri in reading:
        return True
    # GTK handles other events while it waits for the clipboard, such as this key again.
    reading.add(uri)
    try:
        data = copied_files()
    finally:
        reading.discard(uri)
    if not data:
        return False
    job = (uri, data)
    if job in pending:
        # The key is being held down, or m4ssc0py is still answering.
        return True
    try:
        flags = Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDERR_SILENCE
        process = Gio.Subprocess.new([LAUNCHER, "--paste-into", uri, "--stdin"], flags)
    except GLib.Error:
        return False
    # A copy, because the event given to this function is gone when it returns.
    saved = Gtk.get_current_event()
    pending.add(job)

    def sent(process, result):
        # Wait for the exit code: communicate can end before the process does.
        try:
            process.communicate_finish(result)
        except GLib.Error:
            pass
        process.wait_async(None, exited)

    def exited(process, result):
        pending.discard(job)
        try:
            process.wait_finish(result)
        except GLib.Error:
            pass
        if process.get_if_exited() and process.get_exit_status() == 0:
            forget_cut(data)
        else:
            paste_normally(window, saved, uri)

    process.communicate_async(GLib.Bytes.new(data), None, sent)
    return True


def hide_empty_frame(mark):
    """Caja draws a frame around the widgets of extensions, even if none can be seen."""
    box = mark.get_parent()
    frame = mark.get_ancestor(Gtk.Frame)
    if box and frame and all(w.get_name().startswith(MARK) for w in box.get_children()):
        frame.hide()
    return False


class M4ssc0pyPaste(GObject.GObject, FileManager.LocationWidgetProvider):
    def get_widget(self, uri, window):
        if window is not None and window not in windows:
            windows.add(window)
            window.connect("key-press-event", on_key)
            window.connect("destroy", windows.discard)
        mark = Gtk.Box()
        mark.set_no_show_all(True)
        mark.set_name(MARK + uri)
        if "@FM@" == "Caja":
            GLib.idle_add(hide_empty_frame, mark)
        return mark
