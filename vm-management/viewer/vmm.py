#
# Copyright (c) 2025-2026 DGAC/DSNA
#
# This file is part of PADSI.
#
# This software is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation, either version 3 of the License, or
# (at your option) any later version.
#
# This software is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.
#
# You should have received a copy of the GNU General Public License
# along with this software.  If not, see <http://www.gnu.org/licenses/>.
#

from __future__ import annotations

import json
import socket
import syslog
import time
from dataclasses import dataclass
from typing import Any, ClassVar

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, GObject  # pyright: ignore


class QMPException(Exception):
    pass

class QMPConnectException(Exception):
    pass

class QMPResponseException(Exception):
    pass

class QMPNotReadyException(Exception):
    pass

@dataclass
class RemovableDevice:
    name: str
    dev_path: str
    filename: str|None
    locked: bool

    @property
    def loaded(self) -> bool:
        return self.filename is not None

    @property
    def in_use(self) -> bool:
        return self.locked

@dataclass
class QMPResponseReturn:
    id: int
    data: Any|None

@dataclass
class QMPResponseError:
    id: int
    name: str
    descr: str

@dataclass
class QMPEvent:
    name: str
    data: Any|None

class QMP(GObject.GObject):
    __gsignals__:ClassVar = {
        "tray-moved": (GObject.SignalFlags.RUN_FIRST, None, (str, bool,)),
    }

    _single_instance:QMP|None=None

    """Allows to use QEMU's Machine Protocol to manage the VM "from the outside"
    Cf. https://qemu-project.gitlab.io/qemu/interop/qemu-qmp-ref.html
    """
    def __init__(self, socket_file:str):
        GObject.GObject.__init__(self)
        if QMP._single_instance is not None:
            raise QMPException("Only one instance of QMP should be created")
        self._client=socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._client.settimeout(0.5)
        self._sfile=socket_file
        self._connected=False
        self._cmd_id=0 # incremented with each command, serves as command IDs in the QMP protocol
        self._messages:list[QMPResponseReturn|QMPResponseError]=[]
        self._messages_max_size=50
        self._events:list[QMPEvent]=[]
        GLib.timeout_add(500, self._recv_messages_cb)
        GLib.timeout_add(500, self._signal_events)
        QMP._single_instance=self

    def _connect(self):
        """Ensure the connection to the QMP service is operational, processes the Gtk main loop events while initializing the connection"""
        if self._connected:
            return
        try:
            self._client.connect(self._sfile)
            self._connected=True
            self._qmp_greetings()
        except TimeoutError:
            syslog.syslog(syslog.LOG_ERR, "Error while connecting to QEMU's QMP socket: timed out")
        except Exception as e: # noqa: BLE001
            syslog.syslog(syslog.LOG_ERR, f"Error while connecting to QEMU's QMP socket: {e}")
            raise QMPNotReadyException(str(e))

    def _get_reply(self, command_id:int, timeout_ms:int|None=None) -> Any|None:
        """Get a reply for a command, waiting only for a specified time or forever if timeout_ms is None"""
        context = GLib.MainContext.default()
        waited_ms:int=0
        while True:
            for index, msg in enumerate(self._messages):
                if msg.id==command_id:
                    self._messages.pop(index)
                    if isinstance(msg, QMPResponseReturn):
                        return msg.data
                    else:
                        raise QMPException(msg.descr)
            while context.pending():
                context.iteration(False)
            time.sleep(0.05)
            waited_ms+=50
            if timeout_ms is not None and waited_ms>timeout_ms:
                syslog.syslog(syslog.LOG_WARNING, "QMP::_get_reply() timed out")
                return None

    def _signal_events(self):
        events=self._events
        self._events=[]
        for event in events:
            match event.name:
                case "DEVICE_TRAY_MOVED":
                    if event.data is None:
                        syslog.syslog(syslog.LOG_ERR, f"invalid received QMP event '{event.name}': no associated data")
                    else:
                        id=event.data.get("id")
                        open=event.data.get("tray-open")
                        self.emit("tray-moved", id, open)
                case _:
                    syslog.syslog(syslog.LOG_DEBUG, f"unhandled QMP event '{event.name}' / {json.dumps(event.data)}")
        return True # keep running

    def _recv_messages_cb(self):
        if not self._connected:
            return True # keep running
        raw_data=b""
        while True:
            try:
                recv=self._client.recv(1024)
                if recv==b'':
                    return False # socket closed
                raw_data=raw_data+recv
            except BlockingIOError:
                # nothing more to read
                raw_msgs=raw_data.decode().split("\r\n")
                if raw_msgs[-1]=="":
                    raw_msgs.pop()
                for raw in raw_msgs:
                    try:
                        jmsg=json.loads(raw)
                        msg_id=jmsg.get("id")
                        data=jmsg.get("return")
                        msg=None
                        if data is not None:
                            msg=QMPResponseReturn(msg_id, data)
                            syslog.syslog(syslog.LOG_DEBUG, f"received QMPResponseReturn cid={msg_id}: {json.dumps(data)}")
                        else:
                            event=jmsg.get("event")
                            if event is not None:
                                syslog.syslog(syslog.LOG_DEBUG, f"received event:{event}, data:{json.dumps(jmsg.get('data'))}")
                                self._events.append(QMPEvent(event, jmsg.get("data")))
                            else:
                                err=jmsg.get("error")
                                if err is not None:
                                    msg=QMPResponseError(msg_id, jmsg.get("class"), jmsg.get("descr"))
                                    syslog.syslog(syslog.LOG_DEBUG, f"received QMPResponseReturn cid={msg_id}: class:{jmsg.get('class')}, descr:class:{jmsg.get('descr')}")
                                else:
                                    raise QMPResponseException(f"unhandled QMP response '{raw}'")

                        if msg is not None:
                            self._messages.append(msg)
                            if len(self._messages)>self._messages_max_size:
                                self._messages.pop(0)
                    except Exception as e: # noqa: BLE001
                        syslog.syslog(syslog.LOG_ERR, f"ignoring invalid data received from QMP service ({e}): raw")
                return True # keep running
            except Exception as e: # noqa: BLE001
                syslog.syslog(syslog.LOG_ERR, f"error while reading from QMP's socket: {e} ({type(e)})")
                return True # keep running

    def _qmp_greetings(self):
        """Perform the QMP "handshake"
        """
        self._client.setblocking(True)
        recv=self._client.recv(1024) # get the greetings message from the server
        self._client.setblocking(False)
        self._serverinfo=json.loads(recv)
        syslog.syslog(syslog.LOG_DEBUG, f"got QMP service greetings: {self._serverinfo}")
        #self._send_command("qmp_capabilities", { "enable": ["oob"] })
        cid=self._send_command("qmp_capabilities")
        reply=self._get_reply(cid, 10000)
        if reply is None:
            raise QMPConnectException("QMP service failed to reply")
        elif isinstance(reply, QMPResponseError):
            raise QMPConnectException(reply.descr)

    def _send_command(self, cmde:str, arguments:dict|None=None) -> int:
        """Send a command to the QMP socket, and return the command ID"""
        syslog.syslog(syslog.LOG_DEBUG, f"QMP command: {cmde}, arguments: {arguments}")
        self._cmd_id+=1
        self._connect()
        obj:dict={
            "execute": cmde,
            "arguments": arguments if arguments is not None else {},
            "id": self._cmd_id
        }
        self._client.sendall(json.dumps(obj).encode())
        return self._cmd_id

    def get_removable_devices(self, timeout_ms:int|None=None) -> list[RemovableDevice]:
        cid=self._send_command("query-block")
        info=self._get_reply(cid, timeout_ms)
        # info is like:
        # {
        #     "io-status": "ok",
        #     "device": "ide2-cd0",
        #     "locked": false,
        #     "removable": true,
        #     "qdev": "/machine/unattached/device[16]",
        #     "tray_open": false,
        #     "type": "unknown"
        # }
        res:list[RemovableDevice]=[]
        if info is not None:
            for blkdev in info:
                qdev=blkdev.get("qdev")
                if blkdev.get("removable") and qdev and blkdev.get("io-status")=="ok":
                    name=blkdev.get("device")
                    ins=blkdev.get("inserted")
                    locked=blkdev.get("locked", False)
                    file=None if ins is None else ins.get("file")
                    res.append(RemovableDevice(name, qdev, file, locked))
        return res

    def get_removable_device_infos(self, dev_path:str, timeout_ms:int|None=None) -> RemovableDevice|None:
        for rdev in self.get_removable_devices(timeout_ms):
            if rdev.dev_path==dev_path:
                return rdev
        return None

    def execute_command(self, cmde:str, arguments:dict|None=None):
        """Usefull command in the debug mode"""
        cid=self._send_command(cmde, arguments)
        syslog.syslog(syslog.LOG_ERR, f"executed QMP command: {cid=}")

    def set_cdrom_iso(self, name:str, iso_path:str|None, timeout_ms:int|None=None):
        """Change the ISO image attached to a CDROM drive.
        Pass None to eject any existing one
        """
        try:
            # see also QemuDiskHotplug: https://wiki.ubuntu.com/QemuDiskHotplug
            dev_list=self.get_removable_devices(timeout_ms)
            qdev=None
            for dev in dev_list:
                if dev.name==name:
                    qdev=dev
                    break
            if qdev is None:
                raise QMPException("Could not identify any removable block device")

            syslog.syslog(syslog.LOG_ERR, f"set_cdrom_iso on {qdev}")
            if iso_path is None:
                if qdev.filename is not None:
                    self._send_command("eject", {"id": qdev.dev_path})
            else:
                self._send_command("blockdev-change-medium", {"id": qdev.dev_path, "filename": iso_path, "read-only-mode": "read-only", "force": True})
        except QMPException as e:
            syslog.syslog(syslog.LOG_ERR, f"QMP error on set cdrom: {e}")
            raise
