"""Tests the key handling of the Python extensions without a file manager.

Run by `cargo test`, or by hand: python3 -B test_paste.py
"""

import os
import sys
import types
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
CTRL, SHIFT = 4, 1


class Widget:
    def __init__(self, name="", children=(), parent=None):
        self.name, self.children, self.parent, self.handlers = name, list(children), parent, {}
        for child in self.children:
            child.parent = self

    def get_name(self):
        return self.name

    def set_name(self, name):
        self.name = name

    def set_no_show_all(self, _):
        pass

    def get_children(self):
        return self.children

    def get_parent(self):
        return self.parent

    def connect(self, signal, handler):
        self.handlers[signal] = handler


class Container(Widget):
    pass


class Notebook(Container):
    pass


class Entry(Widget):
    pass


class Window(Container):
    focus = None

    def get_focus(self):
        return self.focus


def key(keyval, state=CTRL):
    return types.SimpleNamespace(keyval=keyval, state=state, hardware_keycode=55)


class GError(Exception):
    pass


def load(name, feature="", **modules):
    """Runs an extension against fake libraries."""
    repository = types.ModuleType("gi.repository")
    for key_, value in modules.items():
        setattr(repository, key_, value)
    gi = types.ModuleType("gi")
    gi.require_version = lambda *_: None
    gi.repository = repository
    with open(os.path.join(HERE, name), encoding="utf-8") as file:
        source = file.read().replace("@FM@", "Nemo").replace("@FEATURE@", feature)
    scope = types.ModuleType("extension")
    with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": repository}):
        exec(compile(source, name, "exec"), scope.__dict__)
    return scope


class Gtk3Paste(unittest.TestCase):
    def setUp(self):
        self.clip = {"x-special/gnome-copied-files": b"copy\nfile:///a"}
        contents = lambda kind: kind in self.clip and mock.Mock(
            get_data=lambda: self.clip[kind]
        )
        self.clipboard = mock.Mock(wait_for_contents=contents)
        self.process = mock.Mock()
        self.process.get_if_exited.return_value = True
        self.process.communicate_async = lambda _d, _c, done: done(self.process, None)
        self.process.wait_async = lambda _c, done: setattr(self, "answer", done)
        Gtk = mock.Mock(
            Container=Container, Notebook=Notebook, Editable=Entry, TextView=Entry, Box=Widget
        )
        Gtk.accelerator_get_default_mod_mask.return_value = CTRL | SHIFT
        Gtk.Clipboard.get.return_value = self.clipboard
        keymap = mock.Mock()
        keymap.translate_keyboard_state.return_value = (True, 118, 0, 0, 0)
        Gdk = mock.Mock(KEY_v=118, KEY_V=86)
        Gdk.ModifierType = mock.Mock(CONTROL_MASK=CTRL, side_effect=int)
        Gdk.Keymap.get_for_display.return_value = keymap
        Gdk.Atom.intern = lambda name, _: name
        Gdk.keyval_to_unicode = lambda value: value
        GLib = mock.Mock(Error=GError)
        GLib.get_user_data_dir.return_value = "/data"
        Gio = mock.Mock(SubprocessFlags=mock.Mock(STDIN_PIPE=1, STDERR_SILENCE=2))
        Gio.Subprocess.new.return_value = self.process
        self.spawn, self.replay = Gio.Subprocess.new, Gtk.main_do_event
        provider = type("LocationWidgetProvider", (), {})
        self.ext = load(
            "gtk3_paste.py",
            Gtk=Gtk, Gdk=Gdk, GLib=GLib, Gio=Gio,
            GObject=mock.Mock(GObject=type("GObject", (), {})),
            Nemo=mock.Mock(LocationWidgetProvider=provider),
        )
        access = mock.patch.object(self.ext.os, "access", return_value=True)
        self.access = access.start()
        self.addCleanup(access.stop)
        self.window = Window()
        self.view = Widget("view")
        self.open("file:///to")

    def open(self, uri):
        mark = self.ext.M4ssc0pyPaste().get_widget(uri, self.window)
        slot = Container("slot", [Container("extras", [mark]), Container("box", [self.view])])
        other = self.ext.M4ssc0pyPaste().get_widget("file:///other-tab", self.window)
        Notebook("tabs", [Container("slot", [Container("extras", [other])]), slot])
        self.window.focus = self.view

    def press(self, event=None):
        return self.window.handlers["key-press-event"](self.window, event or key(118))

    def finish(self, code):
        self.process.get_exit_status.return_value = code
        self.answer(self.process, None)

    def test_an_accepted_paste_is_not_repeated(self):
        self.assertTrue(self.press())
        command = self.spawn.call_args[0][0]
        self.assertEqual(command, ["/data/m4ssc0py/paste", "--paste-into", "file:///to", "--stdin"])
        self.assertTrue(self.press(), "a held key is swallowed while waiting")
        self.finish(0)
        self.spawn.assert_called_once()
        self.replay.assert_not_called()
        self.clipboard.clear.assert_not_called()

    def test_a_key_that_repeats_while_the_clipboard_answers_is_one_paste(self):
        read, nested = self.clipboard.wait_for_contents, []

        def slow(kind):
            if not nested:
                nested.append(None)
                nested[0] = self.press()
            return read(kind)

        self.clipboard.wait_for_contents = slow
        self.assertTrue(self.press())
        self.assertEqual(nested, [True])
        self.spawn.assert_called_once()

    def test_other_files_are_not_lost_while_waiting(self):
        self.press()
        self.clip["x-special/gnome-copied-files"] = b"copy\nfile:///b"
        self.assertTrue(self.press())
        self.assertEqual(self.spawn.call_count, 2)

    def test_a_refused_paste_is_handed_back_once(self):
        self.replay.side_effect = lambda _: self.assertFalse(self.press())
        self.press()
        self.finish(1)
        self.replay.assert_called_once()
        self.spawn.assert_called_once()

    def test_nothing_lands_in_a_folder_opened_meanwhile(self):
        self.press()
        self.open("file:///elsewhere")
        self.finish(1)
        self.replay.assert_not_called()

    def test_a_cut_is_forgotten_only_if_accepted_and_unchanged(self):
        kind = "x-special/gnome-copied-files"
        for code, later, cleared in ((1, None, False), (0, b"copy\nfile:///b", False), (0, None, True)):
            self.clip[kind] = b"cut\nfile:///a"
            self.press()
            self.clip[kind] = later or self.clip[kind]
            self.finish(code)
            self.assertEqual(self.clipboard.clear.called, cleared)

    def test_normal_paste_is_left_alone(self):
        self.window.focus = Entry("rename", parent=self.view)
        self.assertFalse(self.press())
        self.window.focus = Widget("side pane")
        self.assertFalse(self.press())
        self.open("sftp://host/x")
        self.assertFalse(self.press())
        self.open("file:///to")
        self.assertFalse(self.press(key(118, CTRL | SHIFT)))
        self.assertFalse(self.press(key(99)))
        self.clip.clear()
        self.assertFalse(self.press())
        self.clip["x-special/mate-copied-files"] = b"copy\nfile:///a"
        self.access.return_value = False
        self.assertFalse(self.press())
        self.access.return_value = True
        self.spawn.side_effect = GError("gone")
        self.assertFalse(self.press())
        self.spawn.side_effect = None
        self.assertTrue(self.press())

    def test_keyboards_with_another_alphabet(self):
        self.assertTrue(self.press(key(0x43C)))


class NautilusPaste(unittest.TestCase):
    def setUp(self):
        self.data = b"cut\nfile:///a"
        self.clipboard = mock.Mock()
        self.clipboard.is_local.return_value = True
        self.clipboard.read_value_async = lambda _k, _p, _c, done: done(self.clipboard, None)
        memory = mock.Mock()
        memory.steal_as_bytes.return_value.get_data.side_effect = lambda: self.data
        self.process = mock.Mock()
        self.process.get_if_exited.return_value = True
        self.process.communicate_async = lambda _d, _c, done: done(self.process, None)
        self.process.wait_async = lambda _c, done: setattr(self, "answer", done)
        Gio = mock.Mock(SubprocessFlags=mock.Mock(STDIN_PIPE=1, STDERR_SILENCE=2))
        Gio.MemoryOutputStream.new_resizable.return_value = memory
        Gio.Subprocess.new.return_value = self.process
        self.spawn = Gio.Subprocess.new
        Gdk = mock.Mock(KEY_v=118, KEY_V=86)
        Gdk.ModifierType = mock.Mock(CONTROL_MASK=CTRL, side_effect=int)
        Gdk.keyval_to_unicode = lambda value: value
        Gdk.content_serialize_async = lambda *args: args[-1](None, None)
        Gtk = mock.Mock(Editable=Entry, TextView=Entry)
        Gtk.accelerator_get_default_mod_mask.return_value = CTRL | SHIFT
        Gtk.Window.get_toplevels.return_value = mock.MagicMock()
        GObject = mock.Mock(GObject=type("GObject", (), {}))
        GObject.type_from_name = lambda name: name
        GObject.type_is_a = lambda a, b: a == b
        GLib = mock.Mock(Error=GError)
        GLib.get_user_data_dir.return_value = "/data"
        self.timeout = GLib.timeout_add_seconds
        self.ext = load(
            "nautilus_paste.py", feature="takeover",
            Gtk=Gtk, Gdk=Gdk, GLib=GLib, Gio=Gio, GObject=GObject, Nautilus=mock.Mock(),
        )
        access = mock.patch.object(self.ext.os, "access", return_value=True)
        access.start()
        self.addCleanup(access.stop)
        Widget.__gtype__ = "GtkWidget"
        self.view = Widget("grid")
        Container("files", [self.view]).__gtype__ = "NautilusFilesView"
        self.view.activate_action = mock.Mock()
        self.location = mock.Mock()
        self.location.get_uri.return_value = "file:///to"
        slot = mock.Mock(get_property=lambda _: self.location)
        self.window = mock.Mock(get_property=lambda _: slot)
        self.window.get_focus.return_value = self.view
        self.window.get_clipboard.return_value = self.clipboard

    def press(self):
        controller = mock.Mock(get_widget=lambda: self.window)
        return self.ext.on_key(controller, 118, 55, CTRL)

    def finish(self, code):
        self.process.get_exit_status.return_value = code
        self.answer(self.process, None)

    def test_accepted(self):
        self.assertTrue(self.press())
        self.assertTrue(self.press())
        self.finish(0)
        self.spawn.assert_called_once()
        # Reading it as text goes through a pipe, which freezes Nautilus.
        self.clipboard.read_async.assert_not_called()
        self.clipboard.set_content.assert_called_once_with(None)
        self.view.activate_action.assert_not_called()

    def test_a_clipboard_that_never_answers(self):
        self.clipboard.read_value_async = lambda *_: None
        self.assertTrue(self.press())
        _seconds, give_up, nothing = self.timeout.call_args[0]
        self.assertFalse(give_up(nothing))
        give_up(nothing)
        self.view.activate_action.assert_called_once_with("view.paste", None)
        self.press()
        self.assertEqual(self.timeout.call_count, 2, "the folder is not stuck")

    def test_other_files_are_not_lost_while_waiting(self):
        self.press()
        self.data = b"copy\nfile:///b"
        self.press()
        self.assertEqual(self.spawn.call_count, 2)

    def test_refused_or_missing(self):
        self.press()
        self.finish(1)
        self.view.activate_action.assert_called_once_with("view.paste", None)
        self.clipboard.set_content.assert_not_called()
        self.spawn.side_effect = GError("gone")
        self.press()
        self.assertEqual(self.view.activate_action.call_count, 2)

    def test_nothing_lands_in_a_folder_opened_meanwhile(self):
        self.press()
        self.location.get_uri.return_value = "file:///elsewhere"
        self.finish(1)
        self.view.activate_action.assert_not_called()

    def test_normal_paste_is_left_alone(self):
        self.window.get_focus.return_value = Entry("rename", parent=self.view)
        self.assertFalse(self.press())
        self.window.get_focus.return_value = Widget("sidebar")
        self.assertFalse(self.press())
        self.window.get_focus.return_value = self.view
        self.location.get_uri.return_value = "sftp://host/x"
        self.assertFalse(self.press())


if __name__ == "__main__":
    unittest.main()
