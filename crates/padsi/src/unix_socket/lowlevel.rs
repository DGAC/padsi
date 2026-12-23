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

use anyhow::{anyhow, bail, Result};
use nix::sys::socket::{recvmsg, sendmsg, ControlMessage, ControlMessageOwned, MsgFlags};
use std::io::IoSliceMut;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::prelude::OwnedFd;
use std::sync::Arc;
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::io::Interest;
use crate::trace::{debug, trace};

/// Sentinel error: the remote peer closed the connection.
#[derive(Debug)]
pub struct ConnectionClosed;
impl std::fmt::Display for ConnectionClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "connection closed by peer")
    }
}
impl std::error::Error for ConnectionClosed {}

const CHUNK: usize = 4096;

// Structure holding some bytes and file descriptors
pub struct RawMessage {
    pub bytes: Vec<u8>,
    pub fds: Vec<Arc<OwnedFd>>,
}

/// Continously and asynchronously read bytes and any passed File Descriptors from the socket
/// and send them over to the specified channel
pub async fn read_raw_messages(stream: Arc<UnixStream>, tx: mpsc::Sender<RawMessage>, trace_context:String) -> Result<()> {
    let stream=stream.as_ref();
    loop {
        match read_one(stream, &trace_context).await {
            Ok(msg) => {
                println!("read_one() -> {}", format_bytes(&msg.bytes));
                tx.send(msg).await?
            }
            Err(err) => {
                return Err(err)
            }
        }
    }
}

/// Asynchronously read bytes and any passed File Descriptors from the socket
pub async fn read_one(stream: &UnixStream, trace_context:&str) -> Result<RawMessage> {
    loop {
        let mut chunk = vec![0u8; CHUNK];
        let read=stream.async_io(Interest::READABLE, || {
            let mut iov = [IoSliceMut::new(&mut chunk)];
            // Space for control message header + some fds
            let mut cmsg_buf = nix::cmsg_space!([RawFd; 16]);

            let msg = recvmsg::<()>(stream.as_raw_fd(), &mut iov, Some(&mut cmsg_buf),
                MsgFlags::empty())
            .map_err(|e| std::io::Error::from_raw_os_error(e as i32))?;

            if msg.bytes==0 {
                // stream socket peer has performed an orderly shutdown
                return Err(std::io::Error::from_raw_os_error(std::io::ErrorKind::Other as i32))
            }

            let mut fds = Vec::new();
            for cmsg in msg.cmsgs()? {
                if let ControlMessageOwned::ScmRights(received_fds) = cmsg {
                    for fd in received_fds {
                        debug!(context = trace_context, fd, "socket-fd-received");
                        // unsafe: fd was just received from the kernel via SCM_RIGHTS
                        // and we take ownership of it here.
                        fds.push(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) }));
                    }
                }
            }
            Ok((msg.bytes, fds))
        }).await;

        match read {
            Ok((nbytes, fds_received)) => {
                debug!(context = trace_context, data=format_bytes(&chunk[..nbytes]), "socket-data-received");
                return Ok(RawMessage { bytes: chunk[..nbytes].into(), fds: fds_received });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // Spurious wakeup, loop back
                continue;
            }
            Err(e) => return Err(anyhow!("recvmsg: {e}"))
        }
    }
}


/// Continously and asynchronously senf bytes and any passed File Descriptors to the socket
/// received from the specified channel
pub async fn write_raw_messages(stream: Arc<UnixStream>, mut rx: mpsc::Receiver<RawMessage>, trace_context:String) -> Result<()> {
    let stream=stream.as_ref();
    loop {
        match rx.recv().await {
            Some(msg) => write_one(stream, &msg, &trace_context).await?,
            None => return Err(anyhow!(ConnectionClosed))
        }
    }
}

/// Asynchronously read bytes and any passed File Descriptors from the socket
pub async fn write_one(stream: &UnixStream, msg: &RawMessage, trace_context:&str) -> Result<()> {
    loop {
        let result = stream.async_io(Interest::WRITABLE, || {
            let iov = [std::io::IoSlice::new(&msg.bytes[..])];

            let ifds:Vec<i32>=msg.fds.iter().map(|fd| fd.as_raw_fd()).collect();
            let cmsgs=vec![ControlMessage::ScmRights(&ifds)];
            sendmsg::<()>(
                stream.as_raw_fd(),
                &iov,
                &cmsgs,
                MsgFlags::empty(),
                None, // no destination address needed for connected socket
            )
            .map_err(|e| std::io::Error::from_raw_os_error(e as i32))
        }).await;

        match result {
            Ok(sent) if sent == msg.bytes.len() => {
                trace!(context=trace_context, data=format_bytes(&msg.bytes[..]), fd=?msg.fds, "socket-sent");
                return Ok(())
            }
            Ok(sent) => bail!("Partial write: {sent}/{}", msg.bytes.len()),
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // Socket buffer full, loop back and wait for writable again.
                continue;
            }
            Err(e) => return Err(anyhow!("sendmsg: {e}")),
        }
    }
}

pub fn format_bytes(data: &[u8]) -> String {
    data.iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                (b as char).to_string()
            } else {
                format!("\\x{:02x}", b)
            }
        })
        .collect()
}
