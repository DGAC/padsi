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

use anyhow::Result;
use std::sync::Arc;
use std::os::unix::prelude::OwnedFd;

use crate::trace::warn;
use super::lowlevel::RawMessage;
use super::message::SocketMessage;

///
/// Bytes buffer along with any received file descriptors
///
pub struct InnerBuffer {
    pub buf: Vec<u8>,
    pub len: usize,
    /// (byte-range-in-buf, fds) received together in one recvmsg call.
    pub pending_fds: Vec<(std::ops::Range<usize>, Vec<Arc<OwnedFd>>)>
}

const CHUNK: usize = 4096;
impl InnerBuffer {
    pub fn new() -> Self {
        Self {
            buf: vec![0u8; CHUNK],
            len: 0,
            pending_fds: Vec::new()
        }
    }

    // take ownership of some bytes at the start and shift remaining fd ranges
    pub fn pop_bytes(&mut self, n: usize) -> Vec<u8> {
        let data = self.buf[..n].to_vec();
        self.buf.copy_within(n..self.len, 0);
        self.len -= n;
        let mut remaining = Vec::new();
        for (range, fds) in self.pending_fds.drain(..) {
            if range.end > n {
                remaining.push(((range.start.saturating_sub(n))..(range.end - n), fds));
            }
        }
        self.pending_fds = remaining;
        data
    }

    pub fn add_to_buffer(&mut self, msg:RawMessage) {
        let start = self.len;
        let end = start + msg.bytes.len();
        if end > self.buf.len() {
            self.buf.resize(end + CHUNK, 0);
        }
        self.buf[start..end].copy_from_slice(&msg.bytes);
        if !msg.fds.is_empty() {
            self.pending_fds.push((start..end, msg.fds));
        }
        self.len = end;
    }

    pub fn take_message<T:SocketMessage>(&mut self) -> Result<Option<T>> {
        if self.len==0 {
            return Ok(None)
        }
        match T::from_raw(&self.buf[..self.len]) {
            Ok(ores) => {
                match ores {
                    Some(mut msg) => {
                        let msg_len=msg.len()?;

                        // Collect fds whose byte ranges fall entirely within [0..msg_len].
                        let fds: Vec<Arc<OwnedFd>> = {
                            let mut collected = Vec::new();
                            let mut remaining = Vec::new();
                            for (range, range_fds) in self.pending_fds.drain(..) {
                                if range.end <= msg_len {
                                    collected.extend(range_fds);
                                } else {
                                    remaining.push((range, range_fds));
                                }
                            }
                            self.pending_fds = remaining;
                            collected
                        };
                        msg.set_fds(fds);

                        self.pop_bytes(msg_len);
                        Ok(Some(msg))
                    },
                    None => {
                        Ok(None)
                    }
                }
            }
            Err(err) => {
                warn!(context="InnerBuffer::take_message", err=%err, "Parse error");
                Err(err)
            }
        }
    }
}
