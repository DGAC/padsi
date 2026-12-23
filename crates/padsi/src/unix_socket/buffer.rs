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

use anyhow::{Result, anyhow};
use tokio::sync::Mutex;
use std::sync::Arc;
use tokio::net::UnixStream;
use tokio::sync::mpsc::{self, Receiver, Sender};
use crate::trace::trace;

use super::lowlevel::{self, ConnectionClosed, RawMessage};
use super::message::SocketMessage;
use super::innerbuffer::InnerBuffer;


pub struct SocketBufferReader {
    stream: Arc<UnixStream>,
    inner: Arc<Mutex<InnerBuffer>>,
    context: String,
    rx_channel: Option<Receiver<RawMessage>>
}

impl SocketBufferReader {
    ///
    /// Get a message from the buffered data, waiting until one is received
    ///
    pub async fn read<T:SocketMessage>(&mut self) -> Result<T> {
        if self.rx_channel.is_none() {
            return Err(anyhow!("SocketBuffer::run() not yet called"))
        }
        {
            // if there is a message available, get it
            let mut core_guard=self.inner.lock().await;
            if let Some(msg)=core_guard.take_message::<T>()? {
                return Ok(msg)
            }
        }
        loop {
            match self.rx_channel.as_mut().unwrap().recv().await {
                Some(msg) => {
                    let mut core_guard=self.inner.lock().await;
                    core_guard.add_to_buffer(msg);
                    match core_guard.take_message::<T>()? {
                        Some(msg) => {
                            return Ok(msg)
                        }
                        None => {
                            trace!("Got data but no message")
                        }
                    }
                }
                None => {
                    return Err(anyhow!(ConnectionClosed)) // self.rx_channel has been closed on the other end
                }
            }
        }
    }
}

pub struct SocketBufferWriter {
    tx_channel: Option<Sender<RawMessage>>
}

impl SocketBufferWriter {
    ///
    /// Send a message
    ///
    pub async fn write<T:SocketMessage>(&self, msg:T) -> Result<()> {
        if self.tx_channel.is_none() {
            return Err(anyhow!("SocketBuffer::run() not yet called"))
        }
        let (data, fds)=msg.to_raw()?;
        let raw=RawMessage{
            bytes: data.into(),
            fds: fds
        };
        match self.tx_channel.as_ref().unwrap().send(raw).await {
            Ok(_) => Ok(()),
            Err(err) => Err(anyhow!("{err}"))

        }
    }
}

///
/// Manage async. receiving and sending of structured messages and file descriptors
///
pub struct SocketBuffer {
    reader: SocketBufferReader,
    writer: SocketBufferWriter

}

impl SocketBuffer {
    /// Wrap a raw (already-connected) Unix socket fd
    pub fn new(stream: UnixStream, context: &str) -> Self {
        let core=InnerBuffer::new();
        Self {
            reader: SocketBufferReader {
                stream: Arc::new(stream),
                inner: Arc::new(Mutex::new(core)),
                context: context.into(),
                rx_channel: None
            },
            writer: SocketBufferWriter {
                tx_channel: None
            }
        }
    }

    /// Start background tasks with channels to receive incoming data and send outgoing data
    pub fn run (&mut self) {
        let (in_tx, in_rx) = mpsc::channel::<lowlevel::RawMessage>(32);
        tokio::spawn(lowlevel::read_raw_messages(self.reader.stream.clone(), in_tx, self.reader.context.clone()));
        let (out_tx, out_rx) = mpsc::channel::<lowlevel::RawMessage>(32);
        tokio::spawn(lowlevel::write_raw_messages(self.reader.stream.clone(), out_rx, self.reader.context.clone()));
        self.reader.rx_channel=Some(in_rx);
        self.writer.tx_channel=Some(out_tx)
    }

    ///
    /// Get the reader and writer parts separately
    ///
    pub fn split(self) -> (SocketBufferReader, SocketBufferWriter) {
        (self.reader, self.writer)
    }

    ///
    /// Get a message from the buffered data, waiting until one is received
    ///
    pub async fn read<T:SocketMessage>(&mut self) -> Result<T> {
        self.reader.read::<T>().await
    }

    ///
    /// Send a message
    ///
    pub async fn write<T:SocketMessage>(&self, msg:T) -> Result<()> {
        self.writer.write::<T>(msg).await
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::OwnedFd;
    use std::{time::Duration};
    use crate::trace::{LevelFilter, TraceConfig, TraceGuard, tracing_setup_json};
    use crate::unix_socket::LineMessage;
    use super::*;

    use std::sync::OnceLock;
    static SETUP: OnceLock<TraceGuard> = OnceLock::new();

    fn init_logging() -> &'static TraceGuard {
        SETUP.get_or_init(|| {
            let trace_conf = TraceConfig::new("/tmp", "test")
                .with_stdout_output(false)
                .with_file_level(LevelFilter::OFF)
                .with_syslog_level(LevelFilter::OFF);
            tracing_setup_json(&trace_conf).expect("Failed to initialize logging")
        })
    }

    #[tokio::test]
    async fn test_send_recv() -> Result<()> {
        let _t = init_logging();
        let (sock1, sock2) = UnixStream::pair()?;
        let mut buffer1=SocketBuffer::new(sock1, "socket1");
        buffer1.run();
        let mut buffer2=SocketBuffer::new(sock2, "socket2");
        buffer2.run();
        buffer1.write(LineMessage::new(b"Hello\nWorld\n")).await?;
        //tokio::time::sleep(Duration::from_millis(100)).await;
        let read=buffer2.read::<LineMessage>().await?;
        assert_eq!(read.get(), b"Hello\n");
        let read=buffer2.read::<LineMessage>().await?;
        assert_eq!(read.get(), b"World\n");
        Ok(())
    }

    #[tokio::test]
    async fn test_close() -> Result<()> {
        let _t = init_logging();
        let (sock1, sock2) = UnixStream::pair()?;
        let mut buffer=SocketBuffer::new(sock1, "socket1");
        buffer.run();
        drop(sock2);
        let read=buffer.read::<LineMessage>().await;
        assert!(read.is_err());
        Ok(())
    }

    use nix::unistd::{pipe, read, write};

    #[tokio::test]
    async fn test_fd() -> Result<()> {
        let _t = init_logging();
        let (sock1, sock2) = UnixStream::pair()?;
        let mut buffer1=SocketBuffer::new(sock1, "socket1");
        buffer1.run();
        let mut buffer2=SocketBuffer::new(sock2, "socket2");
        buffer2.run();

        let (read_fd, write_fd) = pipe().unwrap();
        println!("Created FDs using pipe(): read_fd={read_fd:?}, write_fd={write_fd:?}");
        test_pipe(&read_fd, &write_fd);
        let mut msg=LineMessage::new(b"Hello, with FD\n");
        msg.set_fds(vec![Arc::new(write_fd)]);
        buffer1.write(msg).await?;

        tokio::time::sleep(Duration::from_millis(100)).await;
        let read=buffer2.read::<LineMessage>().await?;
        assert_eq!(read.get(), b"Hello, with FD\n");
        println!("Received FDs: {:?}", read.get_fds());
        assert_eq!(read.get_fds().len(), 1);
        let received_fd=&read.get_fds()[0];
        test_pipe(&read_fd, &received_fd);
        Ok(())
    }

    fn test_pipe(read_fd:&OwnedFd, write_fd:&OwnedFd) {
        write(write_fd, b"test").unwrap();
        let mut buf = [0u8; 128];
        let n = read(read_fd, &mut buf).unwrap();
        println!("read {n} bytes: {}", String::from_utf8_lossy(&buf[..n]));
    }
}
