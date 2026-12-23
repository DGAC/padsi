#!/usr/bin/python3
"""
Minimal screen/window share test for Linux (Wayland and X11).

1. Asks the xdg-desktop-portal ScreenCast API to show the system picker
   (choose a monitor or a single window).
2. Receives a PipeWire stream for that selection.
3. Displays the stream in a new GTK window via GStreamer.

"""
import random
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gst", "1.0")
from gi.repository import Gio, GLib, Gst, Gtk

Gst.init(None)

PORTAL_BUS = "org.freedesktop.portal.Desktop"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
SCREENCAST = "org.freedesktop.portal.ScreenCast"

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
sender = bus.get_unique_name()[1:].replace(".", "_")
portal = Gio.DBusProxy.new_sync(bus, Gio.DBusProxyFlags.NONE, None, PORTAL_BUS, PORTAL_PATH, SCREENCAST, None)


def token():
    return "py" + str(random.randint(0, 2**31))

def portal_request(method, fmt, prefix, options):
    """Call a portal method and wait for its async Request::Response signal."""
    tok = token()
    options = dict(options, handle_token=GLib.Variant("s", tok))
    request_path = f"/org/freedesktop/portal/desktop/request/{sender}/{tok}"

    loop = GLib.MainLoop()
    result = {}

    def on_response(_conn, _sender, _path, _iface, _signal, params):
        result["code"], result["data"] = params.unpack()
        loop.quit()

    # Subscribe BEFORE calling to avoid missing a fast response.
    sub = bus.signal_subscribe(
        PORTAL_BUS, "org.freedesktop.portal.Request", "Response",
        request_path, None, Gio.DBusSignalFlags.NONE, on_response,
    )
    try:
        portal.call_sync(
            method, GLib.Variant(fmt, (*prefix, options)),
            Gio.DBusCallFlags.NONE, -1, None,
        )
        loop.run()  # blocks while the user interacts with the picker
    finally:
        bus.signal_unsubscribe(sub)

    if result["code"] != 0:
        raise RuntimeError(f"{method} cancelled or failed (code {result['code']})")
    return result["data"]


def start_screencast():
    # 1. Session
    data = portal_request("CreateSession", "(a{sv})", (), {"session_handle_token": GLib.Variant("s", token())})
    session = data["session_handle"]

    # 2. Source selection: 1 = monitor, 2 = window, 3 = both
    portal_request(
        "SelectSources", "(oa{sv})", (session,),
        {
            "types": GLib.Variant("u", 3),
            "multiple": GLib.Variant("b", False),
            "cursor_mode": GLib.Variant("u", 2),  # 2 = embed cursor in stream
        },
    )

    # 3. Start -> shows the system picker dialog
    data = portal_request("Start", "(osa{sv})", (session, ""), {})
    streams = data["streams"]
    if not streams:
        raise RuntimeError("No stream selected")
    node_id = streams[0][0]

    # 4. Get a PipeWire remote file descriptor
    _, fd_list = portal.call_with_unix_fd_list_sync(
        "OpenPipeWireRemote",
        GLib.Variant("(oa{sv})", (session, {})),
        Gio.DBusCallFlags.NONE, -1, None, None,
    )
    fd = fd_list.get(0)
    return node_id, fd, session


def close_session(session):
    """Politely tell the portal we're done (removes GNOME's indicator)."""
    try:
        proxy = Gio.DBusProxy.new_sync(
            bus, Gio.DBusProxyFlags.NONE, None, PORTAL_BUS, session,
            "org.freedesktop.portal.Session", None,
        )
        proxy.call_sync("Close", None, Gio.DBusCallFlags.NONE, -1, None)
    except GLib.Error:
        pass  # already closed (e.g. user stopped the share from GNOME)


def main():
    try:
        node_id, fd, session = start_screencast()
    except Exception as e:  # noqa: BLE001
        print(f"Could not start screen share: {e}", file=sys.stderr)
        return 1

    #print(f"Streaming PipeWire node {node_id}")

    # GNOME's "Stop sharing" button makes the portal emit Session.Closed.
    def on_session_closed(*_args):
        print("Share stopped from the desktop, closing.")
        Gtk.main_quit()

    closed_sub = bus.signal_subscribe(PORTAL_BUS, "org.freedesktop.portal.Session", "Closed", session, None, Gio.DBusSignalFlags.NONE, on_session_closed)

    pipeline = Gst.parse_launch(f"pipewiresrc fd={fd} path={node_id} do-timestamp=true ! videoconvert ! gtksink name=sink")
    sink = pipeline.get_by_name("sink")

    win = Gtk.Window(title="Shared view")
    win.set_default_size(960, 540)
    win.add(sink.props.widget)
    win.connect("destroy", Gtk.main_quit)
    win.show_all()

    def on_message(_bus, msg):
        if msg.type == Gst.MessageType.ERROR:
            err, dbg = msg.parse_error()
            print(f"GStreamer error: {err}\n{dbg}", file=sys.stderr)
            Gtk.main_quit()
        elif msg.type == Gst.MessageType.EOS:  # stream ended
            Gtk.main_quit()

    gst_bus = pipeline.get_bus()
    gst_bus.add_signal_watch()
    gst_bus.connect("message", on_message)

    pipeline.set_state(Gst.State.PLAYING)
    try:
        Gtk.main()
    finally:
        pipeline.set_state(Gst.State.NULL)
        bus.signal_unsubscribe(closed_sub)
        close_session(session)
    return 0


if __name__ == "__main__":
    sys.exit(main())
