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

//! Inbound client connection handling and message routing.
//!
//! When a D-Bus application inside a zone connects to the router's socket,
//! a `DBusClient` is created for it. It:
//!   1. Reads D-Bus messages from the application.
//!   2. Uses `Selector` rules to decide which remote D-Bus daemon to forward
//!      each message to, falling back to the zone's own D-Bus.
//!   3. Receives replies from remotes and forwards them back to the client,
//!      translating unique-connection names where necessary.

use crate::remote::DBusRemote;
use crate::handler::{Handler, RemoteType};
use crate::dbus_message::{DBusMessage, hello};
use crate::dbus_message::{MessageType, WellKnownCall};
use anyhow::{Result, anyhow, bail};
use padsi::trace::{info, debug, error, trace, warn};
use padsi::unix_socket::{
    ConnectionClosed, LineMessage, SocketBuffer, SocketBufferReader, SocketBufferWriter,
    SocketMessage,
};
use regex::Regex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, mpsc};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

static CLIENT_SERIAL: AtomicU32 = AtomicU32::new(0);

pub struct RemoteInfo {
    pub bus_name: String,
    sender: UnboundedSender<DBusMessage>,

    // services names tracking
    name_owners_pending: HashMap<u32, String>, // key=serial number of the GetNameOwner call, value=requested service name
    name_owners: HashMap<String, String>, // key=unique connection name, value=service name
}

///
/// Represent the connection of a client application which has connected to the D-Bus router
///
pub struct DBusClient {
    /// client ID
    id: String,

    /// Reading from the connected client
    buf_read: SocketBufferReader,

    /// Writing to the connected client
    buf_write: Arc<Mutex<SocketBufferWriter>>,

    /// Unix socket path for each possible remote D-Bus server
    sockets: HashMap<RemoteType, PathBuf>,

    /// pipeline of message handlers
    pipeline: Arc<Mutex<Vec<Box<dyn Handler + Send + Sync>>>>,

    /// connected remotes
    remotes: Arc<Mutex<HashMap<RemoteType, RemoteInfo>>>,

    /// D-Bus name of the client, assigned by the 1st remote to which a connection is opened
    bus_name: Option<String>
}

impl DBusClient {
    ///
    /// Create a new DBusClient object which will handle all communications with the specified
    /// client program
    ///
    pub fn new(
        stream: UnixStream,
        sockets: HashMap<RemoteType, PathBuf>,
        pipeline: Vec<Box<dyn Handler + Send + Sync>>
    ) -> Result<Self> {
        let n = CLIENT_SERIAL.fetch_add(1, Ordering::Relaxed);
        let id = match stream.peer_cred() {
            Ok(cred) => {
                format!("CLIENT-{n}-{}", cred.pid().unwrap_or(0))
            }
            Err(err) => {
                warn!(module="DBusClient", error=%err, "could not get Unix socket's peer");
                format!("CLIENT-{n}")
            }
        };

        let mut buf = SocketBuffer::new(stream, &id);
        buf.run();
        let (buf_read, buf_write) = buf.split();
        Ok(Self {
            id,
            buf_read,
            buf_write: Arc::new(Mutex::new(buf_write)),
            sockets,
            pipeline: Arc::new(Mutex::new(pipeline)),
            remotes: Arc::new(Mutex::new(HashMap::new())),
            bus_name: None
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub async fn readline(&mut self) -> Result<Vec<u8>> {
        let line = self.buf_read.read::<LineMessage>().await?;
        let (data, _) = line.to_raw()?;
        Ok(data.to_owned().into())
    }

    pub async fn writeline(&self, data: &[u8]) -> Result<()> {
        let line = LineMessage::new(data);
        let buf = self.buf_write.lock().await;
        buf.write(line).await
    }

    ///
    /// Authenticate the client
    ///
    pub async fn authenticate(&mut self, guid: &str) -> Result<()> {
        let raw = self.readline().await?;
        if raw.is_empty() {
            bail!("Empty AUTH opening");
        }

        // First byte must be NUL (Unix credential byte), then an AUTH line.
        // raw[0] is the NUL byte; the rest is the AUTH command (possibly empty).
        let rest = std::str::from_utf8(raw.get(1..).unwrap_or(&[]))
            .unwrap_or("")
            .trim()
            .to_string();

        // If client sent bare "AUTH\r\n" (just the NUL + AUTH), offer EXTERNAL.
        let auth_line = if rest == "AUTH" || rest.is_empty() {
            self.writeline(b"REJECTED EXTERNAL\r\n").await?;
            let next = self.readline().await?;
            String::from_utf8_lossy(&next).trim().to_string()
        } else {
            rest
        };

        if !auth_line.starts_with("AUTH EXTERNAL") {
            self.writeline(b"ERROR unsupported auth method\r\n").await?;
            bail!("Unsupported auth: {auth_line}");
        }

        // If client sent no UID hex data, request it.
        let payload = auth_line
            .trim_start_matches("AUTH EXTERNAL")
            .trim()
            .to_string();
        if payload.is_empty() {
            self.writeline(b"DATA\r\n").await?;
            let _data_line = self.readline().await?;
        }

        self.writeline(format!("OK {guid}\r\n").as_bytes()).await?;

        // Optional: NEGOTIATE_UNIX_FD then BEGIN.
        let line = self.readline().await?;
        let line_str = String::from_utf8_lossy(&line);
        let line_str = line_str.trim();

        let line_str = if line_str == "NEGOTIATE_UNIX_FD" {
            self.writeline(b"AGREE_UNIX_FD\r\n").await?;
            let next = self.readline().await?;
            String::from_utf8_lossy(&next).trim().to_string()
        } else {
            line_str.to_string()
        };

        if line_str != "BEGIN" {
            bail!("Expected BEGIN, got: {line_str:?}");
        }
        Ok(())
    }

    ///
    /// Run the message loop: read from the client, route to remotes, forward
    /// replies back, until the client closes the connection
    ///
    pub async fn run(mut self) -> Result<()> {
        // loop over received messages, queue them to be handled
        trace!(module = "DBusClient", client = self.id, context = "run", "running");
        loop {
            match self.buf_read.read::<DBusMessage>().await {
                Ok(msg) => {
                    let msg_display = format!("{msg}");
                    debug!(module = "DBusClient", client = self.id, context = "run", msg = msg_display, contents = msg.contents_str(), proto = "received-from-client");
                    match msg.message_type() {
                        MessageType::MethodCall => self.handle_client_message_call(msg).await?,
                        MessageType::MethodReturn | MessageType::ReplyError => self.handle_client_message_reply(msg).await?,
                        MessageType::Signal => self.handle_client_message_signal(msg).await?
                    }
                }
                Err(err) => match err.downcast_ref::<ConnectionClosed>() {
                    Some(_) => {
                        debug!(module = "DBusClient", client = self.id, context = "run", proto = "client-disconnected");
                        return Ok(());
                    }
                    None => {
                        error!(module="DBusClient", client=self.id, context="run", proto="comm-error", error=%err, "SocketBufferRead error");
                        return Err(err);
                    }
                },
            }
        }
    }

    // Handle a CALL message coming from the client application
    async fn handle_client_message_call(&mut self, mut msg: DBusMessage) -> Result<()> {
        let serial=msg.serial();
        let ncall = msg.well_known();
        if ncall.is_some() {
            debug!(module="DBusClient", client=self.id, context="handle_client_message", msg_id=serial, ncall=?ncall.unwrap(), "identified well known call");
        }
        let remote={
            let mut pipeline_g=self.pipeline.lock().await;
            let remotes_g=self.remotes.lock().await;
            pipeline_g.iter_mut().find_map(|handler| {
                handler.process_message_from_client(self.bus_name.as_ref(), &remotes_g, &mut msg)
            }
            ).unwrap_or(RemoteType::DEFAULT)
        };

        let is_connected={
            let remotes_g=self.remotes.lock().await;
            remotes_g.get(&remote).is_some()
        };
        trace!(module="DBusClient", context="handle_client_message_method", msg_id=serial, proto="routing", routing_to=?remote, is_connected);
        if !is_connected {
            // we need to connect to the remote
            let (remote_to_client_tx, mut remote_to_client_rx) = mpsc::unbounded_channel::<DBusMessage>();
            let hello_reply=self.connect_to_remote(remote, remote_to_client_tx, &mut remote_to_client_rx).await?;

            if let Some(WellKnownCall::Hello) = ncall {
                let buf = self.buf_write.lock().await;
                trace!(module="DBusClient", context="handle_client_message_method", client=self.id, remote=remote.friendly_name(), contents=hello_reply.contents_str(), proto="send-to-client", msg=%hello_reply);
                if let Err(err) = buf.write(hello_reply).await {
                    error!(module="DBusClient", context="handle_client_message_method", client=self.id, error=%err, "failed to send message through unix socket")
                }
            }

            // create task to handle messages received from the remote
            let client_bus_name=self.bus_name.as_ref().unwrap().clone();
            let cid = self.id.clone();
            let pipeline_c=self.pipeline.clone();
            let remotes_c=self.remotes.clone();
            let buf_write_c=self.buf_write.clone();
            tokio::spawn(async move {
                handle_messages_from_remote(remote, client_bus_name, cid, pipeline_c, remotes_c, buf_write_c, remote_to_client_rx).await
            });
        }

        if let Some(WellKnownCall::Hello) = ncall {
            // Hello message (and its reply) has been handled when the connection to the remote was opened above
        }
        else {
            let mut remotes_g=self.remotes.lock().await;
            let rinfo=remotes_g.get_mut(&remote).ok_or(anyhow!("CODEBUG: connection for remote {remote:?} should be opened"))?;
            if let Some(WellKnownCall::GetNameOwner) = ncall {
                match msg.get_body_as::<String>() {
                    Ok(name) => {
                        rinfo.name_owners_pending.insert(serial, name);
                    }
                    Err(_) => {
                        error!(module="DBusClient", client=self.id, context="handle_client_message", msg_id=serial, "malformed GetNameOwner call, ignoring")
                    }
                }
            }
            // adapt and forward to remote
            adapt_headers_for_client_to_remote(&remote, rinfo, &mut msg);
            trace!(module="DBusClient", context="handle_client_message", client=self.id, remote=remote.friendly_name(), contents=msg.contents_str(), proto="send-to-remote", msg=%msg);
            if let Err(err)=rinfo.sender.send(msg) {
                error!(module="DBusClient", client=self.id, context="handle_client_message", msg_id=serial, error=%err, "failed to send message to remote")
            }
        }
        Ok(())
    }

    // Handle a reply (RETURN or ERROR) message coming from the client application
    async fn handle_client_message_reply(&self, mut msg: DBusMessage) -> Result<()> {
        let remote={
            let mut pipeline_g=self.pipeline.lock().await;
            let remotes_g=self.remotes.lock().await;
            pipeline_g.iter_mut().find_map(|handler| handler.process_message_from_client(self.bus_name.as_ref(), &remotes_g, &mut msg)).unwrap_or(RemoteType::DEFAULT)
        };
        let mut remotes_g=self.remotes.lock().await;
        let rinfo=remotes_g.get_mut(&remote).ok_or(anyhow!("CODEBUG: connection for remote {remote:?} should be opened"))?;
        adapt_headers_for_client_to_remote(&remote, rinfo, &mut msg);
        rinfo.sender.send(msg)?;
        Ok(())
    }

    // Handle a SIGNAL message coming from the client application
    async fn handle_client_message_signal(&self, mut msg: DBusMessage) -> Result<()> {
        // FIXME: ideally signals are only sent to the remote that registered
        // interest via AddMatch. For now we broadcast to the remote which might be interested
        if ! msg.fds.is_none() {
            error!(module="DBusClient", client=self.id, context="handle_client_message", msg_id=msg.serial(), error="signal message contains some file descriptors");
        }
        let remotes_g=self.remotes.lock().await;
        let remote={
            let mut pipeline_g=self.pipeline.lock().await;
            pipeline_g.iter_mut().find_map(|handler| {
                handler.process_message_from_client(self.bus_name.as_ref(), &remotes_g, &mut msg)
            }
            ).unwrap_or(RemoteType::DEFAULT)
        };
        let rinfo=remotes_g.get(&remote).ok_or(anyhow!("CODEBUG: connection for remote {remote:?} should be opened"))?;

        // adapt and forward to remote
        let mut msg_c=msg.clone();
        adapt_headers_for_client_to_remote(&remote, rinfo,  &mut msg_c);
        trace!(module="DBusClient", context="handle_client_message", client=self.id, remote=remote.friendly_name(), contents=msg_c.contents_str(), proto="send-to-remote", msg=%msg_c);
        if let Err(err)=rinfo.sender.send(msg_c) {
            error!(module="DBusClient", client=self.id, context="handle_client_message", msg_id=msg.serial(), error=%err, "failed to send message to remote")
        }
        Ok(())
    }

    pub async fn connect_to_remote(&mut self, remote:RemoteType, remote_to_client_tx: UnboundedSender<DBusMessage>, remote_to_client_rx: &mut UnboundedReceiver<DBusMessage>) -> Result<DBusMessage> {
        let socket_path=self.sockets.get(&remote).ok_or(anyhow!("D-Bus socket for remote {remote:?} is not defined"))?;
        trace!(module = "DBusClient", client = self.id, context = "handle_client_message", "connecting to remote {socket_path:?}");

        {
            let remotes_g=self.remotes.lock().await;
            if remotes_g.contains_key(&remote) {
                return Err(anyhow!("CODEBUG: remote {socket_path:?} already connected"))
            }
        }

        let name=remote.friendly_name();
        let (client_to_remote_tx, client_to_remote_rx) = mpsc::unbounded_channel::<DBusMessage>();
        let mut dbus_remote = DBusRemote::new(&socket_path, name, remote_to_client_tx, client_to_remote_rx).await?;

        let name_c = name.to_string();
        tokio::spawn(async move {
            if let Err(e) = dbus_remote.run().await {
                warn!(module="DBusClient", context="connect_to_remote", to=name_c, error=%e, "Remote loop ended");
            }
        });

        trace!(module = "DBusClient", client = self.id, context = "connect_to_remote", "now connected to remote {socket_path:?}");

        // say hello to remote
        let hello_msg = hello();
        let hello_serial = hello_msg.serial();
        let remote_name= remote.friendly_name();
        debug!(module = "DBusClient", context = "handle_client_method_message", remote = &remote_name, proto = "say-hello");
        trace!(module="DBusClient", context="connect_to_remote", client=self.id, remote=remote.friendly_name(), contents=hello_msg.contents_str(), proto="send-to-remote", msg=%hello_msg);
        client_to_remote_tx.send(hello_msg)?;

        // wait for the reply
        match remote_to_client_rx.recv().await {
            Some(reply) => {
                trace!(module="DBusClient", context="handle_client_method_message", client=self.id, remote=&remote_name, contents=reply.contents_str(), proto="received-from-remote", msg=%reply);
                if let Some(rserial) = reply.reply_serial()
                    && rserial == hello_serial
                {
                    // Hello reply
                    let bus_name=reply.body_reply_hello_0()?;
                    let re=Regex::new(r"^:[0-9]+[0-9\.]*[0-9]+").unwrap();
                    if !re.is_match(&bus_name) {
                        return Err(anyhow!("invalid provided bus name '{bus_name}'"))
                    }
                    info!(module="DBusClient", context="handle_client_method_message", bus_name=%bus_name, proto="hello-reply");

                    // keep track of the bus name the client knows itself as
                    if self.bus_name==None {
                        self.bus_name=Some(bus_name.clone())
                    }

                    let mut remotes_g=self.remotes.lock().await;
                    remotes_g.insert(remote, RemoteInfo {
                        bus_name,
                        sender: client_to_remote_tx,
                        name_owners_pending: HashMap::new(),
                        name_owners: HashMap::new()
                    });
                    Ok(reply)
                } else {
                    return Err(anyhow!("the serial number of remote's reply to hello message is wrong or no serial provided in reply"));
                }
            }
            None => return Err(anyhow!("remote D-Bus server closed connection")), // connection was closed
        }
    }
}

async fn handle_messages_from_remote(remote:RemoteType,
    client_bus_name: String,
    cid: String,
    pipeline_c: Arc<Mutex<Vec<Box<dyn Handler + Send + Sync + 'static >>>>,
    remotes_c: Arc<Mutex<HashMap<RemoteType, RemoteInfo>>>,
    buf_write_c: Arc<Mutex<SocketBufferWriter>>,
    mut remote_to_client_rx: UnboundedReceiver<DBusMessage>) {
    while let Some(mut msg) = remote_to_client_rx.recv().await {
        trace!(module="DBusClient", context="handle_messages_from_remote", client=cid, remote=remote.friendly_name(), contents=msg.contents_str(), proto="received-from-remote", msg=%msg);
        let mut pipeline_g=pipeline_c.lock().await;
        let mut remotes_g=remotes_c.lock().await;
        pipeline_g.iter_mut().find_map(|handler| match handler.process_message_from_remote(&client_bus_name, remote, &remotes_g, &mut msg) {
            true=>Some(()),
            false => None
        });

        // analyse replies from remote
        match msg.message_type() {
            MessageType::MethodReturn | MessageType::ReplyError => {
                if let Some(reply_serial)=msg.reply_serial() {
                    match remotes_g.get_mut(&remote) {
                        Some(rinfo) => {
                            if let Some(name)=rinfo.name_owners_pending.remove(&reply_serial) {
                                if msg.message_type()==MessageType::MethodReturn {
                                    match msg.get_body_as::<String>() {
                                        Ok(reply) => {
                                            rinfo.name_owners.insert(reply, name);
                                        }
                                        Err(_) => {
                                            error!(module="DBusClient", client=cid, context="handle_client_message", msg_id=msg.serial(), "malformed GetNameOwner reply, ignoring")
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            error!("CODEBUG: connection for remote {remote:?} should be opened");
                        }
                    }
                }
            }
            _ => {}
        }

        // rewrite necessary message header parts
        adapt_headers_for_remote_to_client(&client_bus_name, &remote, &remotes_g, &mut msg);

        // forward to client
        let dmsg=format!("{msg}");
        trace!(module="DBusClient", context="handle_client_message", client=cid, remote=remote.friendly_name(), contents=msg.contents_str(), proto="send-to-client", msg=dmsg);
        let buf = buf_write_c.lock().await;
        if let Err(err) = buf.write(msg).await {
            error!(module="DBusClient", context="handle_client_message", client=cid, error=%err, "failed to send message through unix socket")
        }
    }
}

///
/// Alter the headers of a message received from the specified remote in preparation
/// for the message to be send to the client
///
fn adapt_headers_for_remote_to_client(client_bus_name: &str, remote: &RemoteType, remotes_info:&HashMap<RemoteType, RemoteInfo>, msg: &mut DBusMessage) {
    // set the destination to the bus name the client knows of itself
    if let Some(rinfo)=remotes_info.get(remote) && let Some(dest)=msg.destination() && rinfo.bus_name==dest && client_bus_name!=dest {
        match msg.set_destination(client_bus_name) {
            Ok(v) => if v {
                debug!(context="adapt_headers_for_remote_to_client", msg_id=msg.serial(), old_dest=dest, new_dest=client_bus_name, "changed message's destination")
            }
            Err(err) => error!(msg=%msg, new_dest=client_bus_name, error=%err, "could not set new message's destination")
        }

    }
}

///
/// Alter the message's headers in preparation for the message to be send to the specified remote
///
fn adapt_headers_for_client_to_remote(_remote: &RemoteType, rinfo: &RemoteInfo, msg: &mut DBusMessage) {
    // set the sender as the bus name the remote knows the client as
    if let Some(s)=msg.sender() {
        match msg.set_sender(&rinfo.bus_name) {
            Ok(v) => if v {
                debug!(context="adapt_headers_for_client_to_remote", msg_id=msg.serial(), old_sender=s, new_sender=&rinfo.bus_name, "changed message's sender")
            }
            Err(err)=> error!(msg=%msg, new_sender=&rinfo.bus_name, error=%err, "could not set new message's sender")
        }
    }
}
