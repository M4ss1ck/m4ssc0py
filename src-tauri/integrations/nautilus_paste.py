# Installed by m4ssc0py. Turn it off in m4ssc0py's settings, or delete this file.
"""Sends files copied or cut in Nautilus 43 or newer to m4ssc0py.

Installed once for each switch in the settings, with FEATURE saying which one: "takeover"
catches Ctrl+V, "menu" adds an entry to the right-click menu of folders.

The extension interface gives no access to windows, but extensions run inside Nautilus, so GTK
itself can list them. Each window gets a key handler that runs before its shortcuts. If m4ssc0py
is missing or refuses, Nautilus is told to run its own paste action.
"""

import os

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, GObject, Gtk, Nautilus  # noqa: E402

FEATURE = "@FEATURE@"
LAUNCHER = os.path.join(GLib.get_user_data_dir(), "m4ssc0py", "paste")
COPIED_FILES = "x-special/gnome-copied-files"

windows = set()
reading = set()  # folders whose paste is waiting for the clipboard
pending = set()  # folders and files that m4ssc0py is answering for


def has_files(clipboard):
    return clipboard.get_formats().union_serialize_mime_types().contain_mime_type(COPIED_FILES)


def read_files(clipboard, tell):
    """Calls tell with the copied files as bytes, or None."""
    waiting = [tell]

    def done(data):
        if waiting:
            waiting.pop()(data)

    # The program that owns the clipboard may never answer.
    GLib.timeout_add_seconds(5, done, None)
    memory = Gio.MemoryOutputStream.new_resizable()

    if clipboard.is_local():
        # Copied in this Nautilus. Asking for text goes through a pipe that Nautilus fills
        # without waiting for a reader, which freezes it. Take its own value and convert it.
        kind = GObject.type_from_name("NautilusClipboard")

        def converted(_source, result):
            try:
                Gdk.content_serialize_finish(result)
                memory.close(None)
                done(memory.steal_as_bytes().get_data() or None)
            except GLib.Error:
                done(None)

        def got(clipboard, result):
            try:
                value = GObject.Value(kind, clipboard.read_value_finish(result))
            except GLib.Error:
                done(None)
                return
            Gdk.content_serialize_async(
                memory, COPIED_FILES, value, GLib.PRIORITY_DEFAULT, None, converted
            )

        clipboard.read_value_async(kind, GLib.PRIORITY_DEFAULT, None, got)
        return

    def opened(clipboard, result):
        try:
            stream, _kind = clipboard.read_finish(result)
        except GLib.Error:
            done(None)
            return
        close = Gio.OutputStreamSpliceFlags.CLOSE_SOURCE | Gio.OutputStreamSpliceFlags.CLOSE_TARGET
        memory.splice_async(stream, close, GLib.PRIORITY_DEFAULT, None, copied)

    def copied(memory, result):
        try:
            memory.splice_finish(result)
            done(memory.steal_as_bytes().get_data() or None)
        except GLib.Error:
            done(None)

    clipboard.read_async([COPIED_FILES], GLib.PRIORITY_DEFAULT, None, opened)


def hand_over(clipboard, uri, options, done):
    """Gives the copied files to m4ssc0py. Calls done with whether it took them.

    Returns False, without calling done, if it is already looking at this folder's paste.
    """
    if uri in reading:
        return False
    reading.add(uri)
    changes = []
    watch = clipboard.connect("changed", lambda *_: changes.append(1))

    def finish(accepted, data=None):
        pending.discard((uri, data))
        clipboard.disconnect(watch)
        # A cut can be pasted once. Leave the clipboard alone if it has changed since.
        if accepted and data.startswith(b"cut") and not changes:
            clipboard.set_content(None)
        done(accepted)

    def read(data):
        reading.discard(uri)
        if not data:
            finish(False)
            return
        if (uri, data) in pending:
            # The key is being held down, or m4ssc0py is still answering.
            clipboard.disconnect(watch)
            return
        pending.add((uri, data))
        flags = Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDERR_SILENCE
        command = [LAUNCHER, *options, "--paste-into", uri, "--stdin"]
        try:
            process = Gio.Subprocess.new(command, flags)
        except GLib.Error:
            finish(False, data)
            return

        def sent(process, result):
            # Wait for the exit code: the pipes can close before the process ends.
            try:
                process.communicate_finish(result)
            except GLib.Error:
                pass
            process.wait_async(None, exited)

        def exited(process, result):
            try:
                process.wait_finish(result)
            except GLib.Error:
                pass
            finish(process.get_if_exited() and process.get_exit_status() == 0, data)

        process.communicate_async(GLib.Bytes.new(data), None, sent)

    read_files(clipboard, read)
    return True


def is_paste(keyval, keycode, state):
    if state & Gtk.accelerator_get_default_mod_mask() != Gdk.ModifierType.CONTROL_MASK:
        return False
    if keyval in (Gdk.KEY_v, Gdk.KEY_V):
        return True
    # Keyboards with another alphabet: what the same key gives in the first layout. Layouts
    # with Latin letters in other places, such as Dvorak, must not match by position.
    if Gdk.keyval_to_unicode(keyval) < 0x250:
        return False
    display = Gdk.Display.get_default()
    found = display.translate_key(keycode, Gdk.ModifierType(0), 0)
    return bool(found[0]) and found[1] == Gdk.KEY_v


def focused_folder(window):
    """The link of the folder that has the keyboard, or None for text fields and the sidebar."""
    widget = window.get_focus()
    if widget is None or isinstance(widget, (Gtk.Editable, Gtk.TextView)):
        return None
    view = GObject.type_from_name("NautilusFilesView")
    while widget is not None and not GObject.type_is_a(widget.__gtype__, view):
        widget = widget.get_parent()
    slot = window.get_property("active-slot") if widget else None
    location = slot.get_property("location") if slot else None
    uri = location.get_uri() if location else ""
    return uri if uri.startswith("file://") else None


def paste_normally(window, uri):
    if focused_folder(window) == uri and window.get_focus().activate_action("view.paste", None):
        return
    # Another folder is open now, and a normal paste would land there.
    note = ["notify-send", "-a", "m4ssc0py", "Nothing was pasted",
            "m4ssc0py did not take the files. Press Ctrl+V again."]
    try:
        Gio.Subprocess.new(note, Gio.SubprocessFlags.NONE)
    except GLib.Error:
        pass


def on_key(controller, keyval, keycode, state):
    if not is_paste(keyval, keycode, state):
        return False
    window = controller.get_widget()
    uri = focused_folder(window)
    if uri is None:
        return False
    clipboard = window.get_clipboard()
    if not os.access(LAUNCHER, os.X_OK) or not has_files(clipboard):
        return False

    def done(accepted):
        if not accepted:
            paste_normally(window, uri)

    hand_over(clipboard, uri, [], done)
    return True


def watch_windows(toplevels, *_):
    windows.intersection_update(list(toplevels))
    for window in list(toplevels):
        if GObject.type_name(window) == "NautilusWindow" and window not in windows:
            windows.add(window)
            keys = Gtk.EventControllerKey()
            keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)
            keys.connect("key-pressed", on_key)
            window.add_controller(keys)


if FEATURE == "takeover":
    open_windows = Gtk.Window.get_toplevels()
    open_windows.connect("items-changed", watch_windows)
    watch_windows(open_windows)

if FEATURE == "menu":

    class M4ssc0pyMenu(GObject.GObject, Nautilus.MenuProvider):
        def get_background_items(self, *args):
            uri = args[-1].get_uri()
            if not uri.startswith("file://") or not os.access(LAUNCHER, os.X_OK):
                return []
            item = Nautilus.MenuItem(
                name="M4ssc0py::paste",
                label="Paste with m4ssc0py",
                tip="Copy or move the files on the clipboard here",
            )
            item.connect("activate", self.paste, uri)
            return [item]

        def paste(self, _item, uri):
            clipboard = Gdk.Display.get_default().get_clipboard()
            if has_files(clipboard):
                hand_over(clipboard, uri, ["--notify"], lambda _accepted: None)
            else:
                # Starts it without files, which shows the message about an empty clipboard.
                hand = [LAUNCHER, "--notify", "--paste-into", uri, "--copy"]
                Gio.Subprocess.new(hand, Gio.SubprocessFlags.NONE)
