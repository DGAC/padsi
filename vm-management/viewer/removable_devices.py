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

from typing import ClassVar

import gi
from vmm import RemovableDevice

gi.require_version("Gtk", "3.0")
from gi.repository import GObject, Gtk  # pyright: ignore

_debug=False

class RemovableDeviceException(Exception):
    pass

def _pango_filename(filename:str) -> str:
    return f"<a href='dummy'>{filename}</a>"

class RemovableDeviceWidget(Gtk.Box):
    """Widget to represent a removable device (CDROM)
    """
    __gsignals__:ClassVar = {
        "load": (GObject.SignalFlags.RUN_FIRST, None, (str, )),
        "eject": (GObject.SignalFlags.RUN_FIRST, None, ()),
    }

    def __init__(self, label_width:int, dev:RemovableDevice):
        self._dev=dev
        super().__init__(orientation=Gtk.Orientation.HORIZONTAL, spacing=5)

        # name of the device
        label=Gtk.Label(label=f"<b>{dev.name}</b>:")
        label.set_property("xalign", 0)
        label.set_property("use-markup", True)
        label.set_property("ellipsize", True)
        label.set_property("width-chars", label_width)
        self.pack_start(label, False, False, 0)

        # loaded file
        label=Gtk.Label(label="")
        label.set_property("xalign", 0)
        label.set_property("use-markup", True)
        label.set_property("ellipsize", True)
        label.set_property("width-chars", 50)
        label.set_property("track-visited-links", False)
        self.pack_start(label, False, False, 0)
        label.connect("activate-link", self._link_clicked_cb)
        self._file_label=label

        # button to eject
        button=Gtk.Button.new_from_icon_name("media-eject-symbolic", Gtk.IconSize.BUTTON)
        self.pack_start(button, False, False, 0)
        button.connect("clicked", self._eject_cb)
        self._button=button

        self._update_state()
        self.show_all()

    def _update_state(self):
        self._file_label.set_label("<a href='dummy'><i>select file</i></a>" if self._dev.filename is None else _pango_filename(self._dev.filename))
        self._button.set_sensitive(self._dev.filename is not None)
        tooltip="Eject"
        if self._dev.filename is None:
           tooltip="No selected file"
        elif self._dev.locked:
            tooltip="Mounted by the operating system"
        self._button.set_tooltip_text(tooltip)

    def _link_clicked_cb(self, _, uri):
        dlg=Gtk.FileChooserDialog(title="Please choose a folder", parent=None, action=Gtk.FileChooserAction.OPEN)
        dlg.add_buttons(Gtk.STOCK_CANCEL, Gtk.ResponseType.CANCEL, "Select", Gtk.ResponseType.OK)
        response = dlg.run()
        if response == Gtk.ResponseType.OK:
            self._dev.filename=dlg.get_filename()
            self._file_label.set_markup(_pango_filename(str(self._dev.filename)))
            self.emit("load", self._dev.filename)

        dlg.destroy()

    def _eject_cb(self, _):
        self._button.set_sensitive(False)
        self.emit("eject")

    @property
    def device(self) -> RemovableDevice:
        return self._dev

    def update(self, rdev:RemovableDevice):
        self._dev=rdev
        self._update_state()
