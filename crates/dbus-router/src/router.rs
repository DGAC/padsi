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
//! The main D-Bus router: a Unix socket server that accepts inbound
//! connections from D-Bus client applications inside the zone.
//!

use crate::client::DBusClient;
use crate::handler::{RemoteType, Handler, HandlerFactory};
use anyhow::Result;
use padsi::trace::{error, info};
use padsi::unix_socket::ConnectionClosed;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::net::UnixStream;

pub struct DBusRouter {
    /// Unix socket the router is listening on
    router_socket: PathBuf,

    /// sockets' paths to the D-Bus services
    sockets: HashMap<RemoteType, PathBuf>,

    /// list of handlers' factories
    pipeline_factory: Vec<Box<dyn HandlerFactory>>,

    /// server's GUID
    guid: String,
}

impl DBusRouter {
    pub fn new(
        router_socket: impl AsRef<Path>,
        default_socket: impl AsRef<Path>,
        other_socket: Option<impl AsRef<Path>>,
    ) -> Self {
        let mut sockets=HashMap::new();
        sockets.insert(RemoteType::DEFAULT, default_socket.as_ref().into());
        if let Some(p)=other_socket {
            sockets.insert(RemoteType::OTHER, p.as_ref().into());
        }
        Self {
            router_socket: router_socket.as_ref().into(),
            sockets,
            pipeline_factory: Vec::new(),
            guid: random_guid(),
        }
    }

    ///
    /// Add a new handler via a factory
    ///
    pub fn add_factory_handler<H: HandlerFactory + 'static>(&mut self, s: H) {
        self.pipeline_factory.push(Box::new(s));
    }

    ///
    /// Create a listening Unix socket and handle client connections
    ///
    pub async fn run(self) -> Result<()> {
        // Remove any stale socket
        if self.router_socket.exists() {
            std::fs::remove_file(&self.router_socket)?;
        }

        let std_listener = std::os::unix::net::UnixListener::bind(&self.router_socket)?;
        std_listener.set_nonblocking(true)?;
        let listener = tokio::net::UnixListener::from_std(std_listener)?;
        info!(module="DBusRouter", socket=?self.router_socket, "listening");

        // use std::time::Duration;
        // use padsi::trace::debug;
        // tokio::spawn(async move {
        //     loop {
        //         debug!(module = "DBusRouter", "async not starved");
        //         tokio::time::sleep(Duration::from_secs(5)).await
        //     }
        // });

        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let guid = self.guid.clone();
                    info!(
                        module = "DBusRouter",
                        context = "listener.accept()",
                        "new client connection"
                    );
                    let sockets=self.sockets.clone();
                    let pipeline: Vec<Box<dyn Handler + Send + Sync>> =
                        self.pipeline_factory.iter().map(|f| f.create()).collect();
                    tokio::spawn(async move {
                        if let Err(err) = Self::handle_connection(stream, sockets, pipeline, guid).await
                        {
                            if err.downcast_ref::<ConnectionClosed>().is_none() {
                                error!(module="DBusRouter", context="handle_connection", error=%err);
                            }
                        }
                    });
                }
                Err(err) => {
                    error!(module="DBusRouter", context="listener.accept()", error=%err, "accept failed")
                }
            }
        }
    }

    async fn handle_connection(
        stream: UnixStream,
        sockets: HashMap<RemoteType, PathBuf>,
        pipeline: Vec<Box<dyn Handler + Send + Sync>>,
        guid: String,
    ) -> Result<()> {
        info!(
            module = "DBusRouter",
            context = "handle_connection()",
            proto = "client-connected"
        );
        let mut client = DBusClient::new(stream, sockets, pipeline)?;
        client.authenticate(&guid).await?;
        info!(
            module = "DBusRouter",
            context = "handle_connection()",
            client = client.id(),
            proto = "client-authenticated"
        );
        client.run().await
    }
}

fn random_guid() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::time::SystemTime;
    let mut h = DefaultHasher::new();
    SystemTime::now().hash(&mut h);
    std::process::id().hash(&mut h);
    let v = h.finish();
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&v.to_le_bytes());
    b[8..].copy_from_slice(&(v ^ 0xdeadbeef_cafebabe_u64).to_le_bytes());
    hex::encode(b)
}
