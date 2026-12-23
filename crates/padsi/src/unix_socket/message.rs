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
use std::borrow::Cow;
use std::sync::Arc;
use std::os::unix::prelude::OwnedFd;


//
// SocketMessage trait, representing a parsed (application level) message
//
pub trait SocketMessage {
    fn to_raw<'a>(&'a self) -> Result<(Cow<'a, [u8]>, Vec<Arc<OwnedFd>>)>;
    fn from_raw(bytes: &[u8]) -> Result<Option<Self>>
    where
        Self:Sized;
    fn set_fds(&mut self, fds: Vec<Arc<OwnedFd>>);
    fn len(&self) -> Result<usize>;
}

///
/// Message is a single line terminated by a `\n`
///
#[derive(Debug)]
pub struct LineMessage {
    contents: Vec<u8>,
    fds: Vec<Arc<OwnedFd>>,
}

impl LineMessage {
    pub fn new(data: &[u8]) ->Self {
        Self {
            contents: data.into(),
            fds: vec![]
        }
    }

    pub fn get(&self) -> &[u8] {
        &self.contents
    }

    pub fn get_fds(&self) -> &Vec<Arc<OwnedFd>> {
        &self.fds
    }
}

impl SocketMessage for LineMessage {
    fn to_raw<'a>(&'a self) -> Result<(Cow<'a, [u8]>, Vec<Arc<OwnedFd>>)> {
        Ok((Cow::Borrowed(&self.contents), self.fds.clone()))
    }

    fn from_raw(bytes: &[u8]) -> Result<Option<Self>> {
        match bytes.iter().position(|&b| b == b'\n') {
            Some(pos) => {
                let res=LineMessage {
                    contents: bytes[..pos+1].into(),
                    fds: vec![]
                };
                Ok(Some(res))
            }
            None => Ok(None)
        }
    }

    fn set_fds(&mut self, fds: Vec<Arc<OwnedFd>>) {
        self.fds=fds
    }

    fn len(&self) -> Result<usize> {
        Ok(self.contents.len())
    }
}
