#!/usr/bin/env python3
"""FixtureApp for Linux: a tiny, deterministic target for the Linux client's
tests, like app/Sources/FixtureApp on macOS.

A search field, a password field, a Search button, a result label, result
links, and a Send button that asks for confirmation. Every control has an
accessible name and id so tests read state back over AT-SPI. Prints
`ready <pid>` once its window is on screen, and one line per action.

    python3 fixture_app.py [--app FixtureApp] [--at X,Y] [--size W,H] [--bg #RRGGBB]

GTK 3 through PyGObject (Debian/Ubuntu: python3-gi gir1.2-gtk-3.0).
"""

import argparse
import os
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402


def name(widget, text, ident):
    acc = widget.get_accessible()
    acc.set_name(text)
    if hasattr(acc, "set_accessible_id"):  # ATK 2.34+
        acc.set_accessible_id(ident)


def say(*words):
    print(*words, flush=True)


class Fixture(Gtk.Window):
    def __init__(self, args):
        super().__init__(title=args.app)
        self.set_default_size(*args.size)
        self.move(*args.at)
        if args.bg:
            css = Gtk.CssProvider()
            css.load_from_data(f"window, box {{ background-color: {args.bg}; }}".encode())
            self.get_style_context().add_provider(css, Gtk.STYLE_PROVIDER_PRIORITY_USER)
            self.css = css
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10, margin=16)
        if args.bg:
            box.get_style_context().add_provider(self.css, Gtk.STYLE_PROVIDER_PRIORITY_USER)
        self.add(box)

        title = Gtk.Label(label="Fixture", xalign=0)
        box.pack_start(title, False, False, 0)

        row = Gtk.Box(spacing=8)
        self.query = Gtk.Entry(placeholder_text="Search")
        name(self.query, "Search", "search-field")
        self.query.connect("activate", lambda *_: self.search())
        row.pack_start(self.query, True, True, 0)
        search = Gtk.Button(label="Search")
        name(search, "Search", "search-button")
        search.connect("clicked", lambda *_: self.search())
        row.pack_start(search, False, False, 0)
        box.pack_start(row, False, False, 0)

        self.password = Gtk.Entry(visibility=False, placeholder_text="Password")
        name(self.password, "Password", "password-field")
        self.password.set_text(os.environ.get("FIXTURE_SECRET", "hunter2"))
        box.pack_start(self.password, False, False, 0)

        self.result = Gtk.Label(label="No search yet", xalign=0)
        name(self.result, "No search yet", "result-label")
        box.pack_start(self.result, False, False, 0)

        self.links = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        box.pack_start(self.links, False, False, 0)

        send_row = Gtk.Box(spacing=8)
        send = Gtk.Button(label="Send")
        name(send, "Send", "send-button")
        send.connect("clicked", lambda *_: self.confirm(True))
        send_row.pack_start(send, False, False, 0)
        self.send_state = Gtk.Label(label="Not sent")
        name(self.send_state, "Not sent", "send-state")
        send_row.pack_start(self.send_state, False, False, 0)
        box.pack_start(send_row, False, False, 0)

        self.confirm_row = Gtk.Box(spacing=8)
        self.confirm_row.pack_start(Gtk.Label(label="Send this message?"), False, False, 0)
        for text, ident, state in (("Confirm", "confirm-send", "Sent"), ("Cancel", "cancel-send", "Cancelled")):
            b = Gtk.Button(label=text)
            name(b, text, ident)
            b.connect("clicked", lambda _b, s=state: self.sent(s))
            self.confirm_row.pack_start(b, False, False, 0)
        box.pack_start(self.confirm_row, False, False, 0)

        self.connect("destroy", Gtk.main_quit)
        self.connect("map-event", self.mapped)
        self.show_all()
        self.confirm_row.hide()

    def mapped(self, *_):
        # Report once the first frame is drawn, so tests never race the paint.
        GLib.timeout_add(150, lambda: say("ready", os.getpid()) and False)
        return False

    def set_label(self, label, text):
        label.set_text(text)
        label.get_accessible().set_name(text)

    def search(self):
        q = self.query.get_text()
        self.set_label(self.result, f"Results for {q}" if q else "Type something first")
        for child in self.links.get_children():
            self.links.remove(child)
        for i in range(1, 4 if q else 1):
            link = Gtk.LinkButton(uri=f"fixture://{i}", label=f"{q} result {i}")
            name(link, f"{q} result {i}", f"result-{i}")
            link.connect("activate-link", lambda _l, i=i: say("opened", i) or True)
            self.links.pack_start(link, False, False, 0)
        self.links.show_all()
        say("search", q)

    def confirm(self, show):
        self.confirm_row.set_visible(show)
        say("confirm")

    def sent(self, state):
        self.set_label(self.send_state, state)
        self.confirm_row.hide()
        say("send", state)


def pair(text):
    a, b = text.split(",")
    return int(a), int(b)


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--app", default="FixtureApp", help="title and WM_CLASS (GTK itself takes --name)")
    ap.add_argument("--at", type=pair, default=(40, 40))
    ap.add_argument("--size", type=pair, default=(420, 340))
    ap.add_argument("--bg", default="")
    args = ap.parse_args()
    # WM_CLASS ("FixtureApp", "FixtureApp"), what `--private FixtureApp` matches.
    GLib.set_prgname(args.app)
    Gdk.set_program_class(args.app)
    GLib.set_application_name(args.app)
    Fixture(args)
    Gtk.main()
    return 0


if __name__ == "__main__":
    sys.exit(main())
