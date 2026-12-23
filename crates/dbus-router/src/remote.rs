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
//! Keeps information about an outbound connection to a remote D-Bus service
//!

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::net::UnixStream;
use padsi::unix_socket::{ConnectionClosed, LineMessage, SocketBuffer, SocketBufferReader, SocketBufferWriter};
use crate::dbus_message::DBusMessage;
use anyhow::{anyhow, bail, Result};
use padsi::trace::{error, info, warn, trace};
use std::path::Path;

///
/// An outbound connection to a remote D-Bus service, connecting, authenticating and sending
/// back and forth D-Bus messages
///
pub struct DBusRemote {
    name: String,
    buf_read: SocketBufferReader,
    buf_write: Option<SocketBufferWriter>,
    tx_to_client: UnboundedSender<DBusMessage>,
    rx_from_client: Option<UnboundedReceiver<DBusMessage>>
}

impl DBusRemote {
    ///
    /// Connect to a remote D-Bus service
    ///
    pub async fn new(socket_path: impl AsRef<Path>, name:&str, tx_to_client: UnboundedSender<DBusMessage>, rx_from_client:UnboundedReceiver<DBusMessage>) -> Result<Self> {
        trace!(module="DBusRemote", context="new()", to=name, "connecting");
        let spath=socket_path.as_ref();
        if !Path::new(spath).exists() {
            bail!("Unix socket '{:?}' does not exist", spath);
        }

        let stream = UnixStream::connect(spath).await?;
        let mut buf = SocketBuffer::new(stream, &format!("REMOTE-{:?}", spath));
        buf.run();
        info!(module="DBusRemote", context="new", proto="remote-connect", to=name, socket=?spath);
        let guid=Self::authenticate(name, &mut buf).await?;
        info!(module="DBusRemote", context="new", proto="remote-authenticated", to=name, socket=?spath, guid);

        let (buf_read, buf_write)=buf.split();
        Ok(Self {
            name: name.into(),
            buf_read: buf_read,
            buf_write: Some(buf_write),
            tx_to_client,
            rx_from_client: Some(rx_from_client)
        })
    }

    /// Run the read loop: read messages from the remote and transfer it to the DBusClient
    pub async fn run(&mut self) -> Result<()> {
        trace!(module="DBusRemote", context="run", remote=self.name, "running");

        let mut rx_from_client=self.rx_from_client.take().ok_or(anyhow!("CODEBUG: run() method already used"))?;
        let buf_write=self.buf_write.take().ok_or(anyhow!("CODEBUG: run() method already used"))?;
        let name_c=self.name.clone();
        tokio::spawn(async move {
            loop {
                match rx_from_client.recv().await {
                    Some (msg) => {
                        if let Err(err)=buf_write.write(msg).await {
                            error!(module="DBusRemote", context="run", error=%err, remote=name_c, "failed to send message through unix socket")
                        }
                    }
                    None => break
                }
            }
        });

        loop {
            match self.buf_read.read::<DBusMessage>().await {
                Ok(msg) => {
                    let d=format!("{msg}");
                    if let Err(err)=self.tx_to_client.send(msg) {
                        error!(module="DBusRemote", context="run", msg=d, error=%err, remote=self.name, "could not transfer message")
                    }
                }
                Err(err) => {
                    match err.downcast_ref::<ConnectionClosed>() {
                        Some(_) => {
                            trace!(module="DBusRemote", context="run", "connection closed by peer");
                            return Ok(())
                        }
                        None => {
                            trace!(module="DBusRemote", context="run", error=%err, remote=self.name, "error");
                            return Err(err)
                        }
                    }
                }
            }
        }
    }

    /// Perform SASL EXTERNAL authentication
    async fn authenticate(name:&str, buf: &mut SocketBuffer) -> Result<String> {
        buf.write(LineMessage::new(b"\x00AUTH\r\n")).await?;
        let line = buf.read::<LineMessage>().await?;

        let line = if line.get() == b"REJECTED EXTERNAL\r\n" {
            buf.write(LineMessage::new(b"AUTH EXTERNAL\r\n")).await?;
            buf.read::<LineMessage>().await?
        } else {
            line
        };

        let line = if line.get() == b"DATA\r\n" {
            buf.write(LineMessage::new(b"DATA\r\n")).await?;
            buf.read::<LineMessage>().await?
        } else {
            line
        };

        if !line.get().starts_with(b"OK ") {
            bail!("Auth failed, server said: {:?}", String::from_utf8_lossy(&line.get()));
        }
        let guid = String::from_utf8_lossy(&line.get()[3..]).trim().to_string();

        buf.write(LineMessage::new(b"NEGOTIATE_UNIX_FD\r\n")).await?;
        let line = buf.read::<LineMessage>().await?;
        if !line.get().starts_with(b"AGREE_UNIX_FD") {
            warn!(module="DBusRemote", context="authenticate()", remote=name, "remote did not agree to pass Unix FDs");
        }
        buf.write(LineMessage::new(b"BEGIN\r\n")).await?;
        Ok(guid)
    }
}
