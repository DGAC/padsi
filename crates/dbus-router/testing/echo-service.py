#!/usr/bin/env python3
"""
Minimal D-Bus service for testing purposes.

Exposes:
  - Method:  Echo(s) -> s
  - Method:  Err(s), always raise an exception
  - Signal:  EchoSignal(s)
"""

import sys

import gi

gi.require_version("GLib", "2.0")
from gi.repository import GLib  # pyright: ignore
from pydbus import SessionBus
from pydbus.generic import signal


class DBusService:
    """
    <node>
        <interface name='padsi.testing.Echo'>
            <method name='Echo'>
                <arg type='s' name='message' direction='in'/>
                <arg type='s' name='response' direction='out'/>
            </method>
            <method name='Err'>
                <arg type='s' name='message' direction='in'/>
                <arg type='s' name='response' direction='out'/>
            </method>
            <signal name='EchoSignal'>
                <arg type='s' name='message'/>
            </signal>
        </interface>
    </node>
    """
    def __init__(self, objname:str) -> None:
        self._objname=objname

    def Echo(self, message):
        data=f"{self._objname}[{message}]"
        print(f"{self._objname}: Echo('{message}') called, reply: {data}")
        self.EchoSignal(data) # pyright: ignore
        return data

    def Err(self, message):
        print(f"{self._objname}: Err('{message}') called")
        raise Exception(f"{self._objname}: Err('{message}') called") # noqa: TRY002

    EchoSignal=signal()



if __name__ == "__main__":
    try:
        objname=sys.argv[1]
    except IndexError:
        print(f"Usage: {sys.argv[0]} <ObjectName>", file=sys.stderr)
        sys.exit(1)

    bus = SessionBus()
    service = DBusService(objname)

    print(f"Service: padsi.testing.{objname}")
    bus.publish(f"padsi.testing.{objname}", service)

    # D-Bus service running as 'padsi.testing.AppsService' (name depending on the passed argument) on the session bus
    # Object path: /padsi/testing/AppsService
    # Single interface: padsi.testing.Echo
    #
    # Try from another terminal:
    #   busctl --user call padsi.testing.AppsService /padsi/testing/AppsService padsi.testing.Echo Echo s 'hello'
    #   gdbus call --session -d padsi.testing.AppsService -o /padsi/testing/AppsService -m padsi.testing.Echo.Echo 'hello'
    #   dbus-monitor --session "interface='padsi.testing.Echo'"
    #
    # Press Ctrl+C to stop.

    loop = GLib.MainLoop()
    try:
        loop.run()
    except KeyboardInterrupt:
        pass
