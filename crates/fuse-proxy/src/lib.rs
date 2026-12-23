use anyhow::Result;
use padsi::trace::warn;
use padsi::unix_socket::SocketMessage;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::os::unix::prelude::OwnedFd;
use std::sync::Arc;

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    FuserMount {
        /// Mount options with `fd=<N>` stripped out
        options: String,
        /// Target mountpoint path (translated or raw)
        mountpoint: String,
        quiet: bool,
        #[serde(skip)]
        fd: Option<Arc<OwnedFd>>,
    },
    FuserUnmount {
        mountpoint: String,
        lazy: bool,
    },
    Umount {
        mountpoint: String,
        args: Vec<String>,
    },
}

impl SocketMessage for Request {
    fn to_raw<'a>(&'a self) -> Result<(Cow<'a, [u8]>, Vec<Arc<OwnedFd>>)> {
        let data = serde_json::to_vec(self)?;
        match self {
            Self::FuserMount { fd, .. } => {
                let fds = match fd {
                    Some(fd) => vec![fd.clone()],
                    None => vec![],
                };
                Ok((Cow::Owned(data), fds))
            }
            _ => Ok((Cow::Owned(data), vec![])),
        }
    }

    fn from_raw(bytes: &[u8]) -> Result<Option<Self>> {
        let req: Request = serde_json::from_slice(bytes)?;
        Ok(Some(req))
    }

    fn set_fds(&mut self, fds: Vec<Arc<OwnedFd>>) {
        match self {
            Self::FuserMount { fd, .. } => {
                if !fds.is_empty() {
                    let x = fds.first().unwrap().clone();
                    *fd = Some(x);
                    if fds.len() > 1 {
                        warn!("received more than one FD for mount operation")
                    }
                }
            }
            _ => {
                warn!("received a FD for the unmount operation, ignored")
            }
        }
    }

    fn len(&self) -> Result<usize> {
        Ok(serde_json::to_vec(self)?.len())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response<'a> {
    pub status: i32,
    pub stdout: Cow<'a, str>,
    pub stderr: Cow<'a, str>,
}

impl<'s> SocketMessage for Response<'s> {
    fn to_raw<'a>(&'a self) -> Result<(Cow<'a, [u8]>, Vec<Arc<OwnedFd>>)> {
        let data = serde_json::to_vec(self)?;
        Ok((Cow::Owned(data), vec![]))
    }

    fn from_raw(bytes: &[u8]) -> Result<Option<Self>> {
        let req: Response<'_> = serde_json::from_slice(bytes)?;
        Ok(Some(req))
    }

    fn set_fds(&mut self, _fds: Vec<Arc<OwnedFd>>) {}

    fn len(&self) -> Result<usize> {
        Ok(serde_json::to_vec(self)?.len())
    }
}
