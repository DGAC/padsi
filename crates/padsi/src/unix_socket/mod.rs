//
// Copyright (c) 2026 DGAC/DSNA
//
// This file is part of PADSI.
//
// This software is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This software is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this software.  If not, see <http://www.gnu.org/licenses/>.
//

//!
//! Module to make it easy to receive and send messages and file descriptors via Unix sockets
//! in async mode.
//!

mod buffer;
mod innerbuffer;
mod lowlevel;
mod message;

pub use message::SocketMessage;
pub use lowlevel::{bytes_to_string, ConnectionClosed};
pub use message::LineMessage;
pub use buffer::{SocketBuffer, SocketBufferReader, SocketBufferWriter};
