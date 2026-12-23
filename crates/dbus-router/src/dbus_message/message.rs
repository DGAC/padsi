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


use padsi::unix_socket::SocketMessage;
use padsi::trace::warn;
use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::os::unix::prelude::OwnedFd;
use std::borrow::Cow;
use std::fmt::{self, Display};
use std::sync::{Arc, RwLock};
use zbus::wire::serialized::{Context, Data};
use zbus::{wire::Endian, Variant};
use super::message_header::{MessageHeader, MessageType, ParseError, WellKnownCall};


const MAX_DBUS_MESSAGE_SIZE: usize = 128 * 1024 * 1024; // 128 MiB

#[derive(Clone)]
struct Inner {
    header: MessageHeader,
    wire_data: Vec<u8>,
    body_length: u32,
    body_offset: usize,
    dirty: bool, // true if header or contents has changed and wire_data needs to be re-computed
}

///
/// A D-Bus message as it flows through the router.
///
#[derive(Clone)]
pub struct DBusMessage {
    inner: Arc<RwLock<Inner>>,
    pub fds: Option<Vec<Arc<OwnedFd>>>,
    pub conn_id: Option<String>,
}

///
/// D-Bus message
///
impl DBusMessage {
    // parse a blob of data and try to extract the first complete message
    // Returns `None` is there was not enough data to create the message
    pub fn parse(blob: &[u8]) -> Result<Option<Self>> {
        let (header, body_length, body_offset)= match MessageHeader::parse(blob) {
            Ok(h) => h,
            Err(ParseError::TooShort) => return Ok(None),
            Err(err) => return Err(anyhow!("{err}"))
        };

        let msg_len=body_offset+body_length as usize;
        if msg_len>MAX_DBUS_MESSAGE_SIZE {
            return Err(anyhow!("size above maximum D-Bus message size"))
        }
        if blob.len() >= msg_len {
            Ok(Some(Self {
                inner: Arc::new(RwLock::new(Inner {
                    header: header,
                    wire_data: blob[..msg_len].into(),
                    body_length,
                    body_offset,
                    dirty: false,
                })),
                fds: None,
                conn_id: None
            }))
        }
        else {
            Ok(None)
        }
    }

    pub fn header_len(&self) -> usize {
        self.inner.read().unwrap().body_offset
    }

    pub fn body_len(&self) -> u32 {
        self.inner.read().unwrap().body_length
    }

    ///
    /// Get the message type
    ///
    pub fn message_type(&self) -> MessageType {
        self.inner.read().unwrap().header.message_type
    }

    ///
    /// Get the message's serial number
    ///
    pub fn serial(&self) -> u32 {
        self.inner.read().unwrap().header.serial
    }

    ///
    /// Get the REPLY_SERIAL header field:tThe serial number of the message this message is a reply to
    ///
    pub fn reply_serial(&self) -> Option<u32> {
        self.inner.read().unwrap().header.reply_serial()
    }

    ///
    /// Get the message's signature
    ///
    pub fn signature(&self) -> String {
        self.inner.read().unwrap().header.signature()
    }

    pub fn set_file_descriptors(&mut self, fds: Vec<Arc<OwnedFd>>) {
        self.fds=Some(fds)
    }

    pub fn set_conn_id(&mut self, conn_id: Option<&str>) {
        if let Some(conn_id)=conn_id {
            self.conn_id=Some(String::from(conn_id))
        }
    }

    pub fn well_known(&self) -> Option<WellKnownCall> {
        self.inner.read().unwrap().header.well_known()
    }

    // For a reply to an Hello request, get the unique name
    // assigned by the server, which is a STRING at position 0
    pub fn body_reply_hello_0(&self) -> Result<String> {
        let inner=self.inner.read().unwrap();
        let header=&inner.header;
        if header.message_type!=MessageType::MethodReturn {
            return Err(anyhow!("not a Hello reply D-Bus message"))
        }
        let ctxt = Context::new(header.endian, 0);
        let data = Data::new(&inner.wire_data[inner.body_offset..], ctxt);
        match data.deserialize::<String>() {
            Ok((s, _,)) => Ok(s),
            Err(_) => Err(anyhow!("could not parse Hello reply body"))
        }
    }

    pub fn get_body_as<T>(&self) -> Result<T>
    where T: serde::de::DeserializeOwned + zbus::Type {
        let inner=self.inner.read().unwrap();
        let ctxt = Context::new(inner.header.endian, 0);
        let data = Data::new(&inner.wire_data[inner.body_offset..], ctxt);
        match data.deserialize::<T>() {
            Ok((s, _,)) => Ok(s),
            Err(err) => Err(anyhow!("could not deserialize message's body ({err})"))
        }
    }

    ///
    /// Change the message's body (note that the message's signature must not change)
    ///
    pub fn set_body_as<T>(&mut self, value:&T) -> Result<()>
    where T: serde::Serialize + zbus::Type {
        let mut inner=self.inner.write().unwrap();
        let ctxt = Context::new(inner.header.endian, 0);
        let data = zbus::wire::to_bytes(ctxt, value)?;
        let new_body=data.bytes();
        let boffset=inner.body_offset;
        inner.wire_data.truncate(boffset);
        inner.wire_data.extend_from_slice(new_body);

        // set the new body length in the header
        if new_body.len() + inner.body_offset > u32::MAX as usize {
            return Err(anyhow!("maximum D-Bus message size reached"))
        }
        let body_length = new_body.len() as u32;
        let length_bytes = match inner.header.endian {
            Endian::Little => body_length.to_le_bytes(),
            Endian::Big => body_length.to_be_bytes(),
        };
        inner.wire_data[4..8].copy_from_slice(&length_bytes);
        inner.body_length=body_length;
        Ok(())
    }

    ///
    /// Get the message's destination
    ///
    pub fn destination(&self) -> Option<String> {
        self.inner.read().unwrap().header.destination().and_then(|v| Some(String::from(v)))
    }

    ///
    /// Set or change the message's destination
    ///
    pub fn set_destination(&mut self, destination: &str) -> Result<bool> {
        let mut inner=self.inner.write().unwrap();
        inner.dirty=true;
        Ok(inner.header.set_destination(destination)?)
    }

    ///
    /// Get the message's sender
    ///
    pub fn sender(&self) -> Option<String> {
        self.inner.read().unwrap().header.sender().and_then(|v| Some(String::from(v)))
    }

    ///
    /// Set or change the message's sender
    ///
    pub fn set_sender(&mut self, sender: &str) -> Result<bool> {
        let mut inner=self.inner.write().unwrap();
        inner.dirty=true;
        Ok(inner.header.set_sender(sender)?)
    }

    ///
    /// Get the message's path
    ///
    pub fn path(&self) -> Option<String> {
        self.inner.read().unwrap().header.path().and_then(|v| Some(String::from(v)))
    }

    ///
    /// Set or change the message's path
    ///
    pub fn set_path(&mut self, path: &str) -> Result<bool> {
        let mut inner=self.inner.write().unwrap();
        inner.dirty=true;
        Ok(inner.header.set_path(path)?)
    }

    ///
    /// Get the INTERFACE header field: the interface to invoke a method call on,
    /// or that a signal is emitted from. Optional for method calls, required for signals.
    ///
    pub fn interface(&self) -> Option<String> {
        self.inner.read().unwrap().header.interface().and_then(|v| Some(String::from(v)))
    }

    ///
    /// Get the MEMBER header field: either the method name or signal name.
    ///
    pub fn member(&self) -> Option<String> {
        self.inner.read().unwrap().header.member().and_then(|v| Some(String::from(v)))
    }

    ///
    /// Get the contents of the message as a string
    ///
    pub fn contents_str(&self) -> Option<String> {
        let inner=self.inner.read().unwrap();
        let sig=inner.header.signature();
        let bytes=&inner.wire_data[inner.body_offset..];
        // [len][signature][0][payload]
        let mut buf = Vec::with_capacity(2 + sig.len() + bytes.len());
        buf.push(sig.len() as u8);
        buf.extend_from_slice(sig.as_bytes());
        buf.push(0);
        let prefix_len = buf.len();
        buf.extend_from_slice(bytes);

        // Alignment is computed from the absolute position. Choose a start
        // position so the payload begins on an 8-byte boundary, which keeps
        // the original alignment intact (assuming the payload started at 0).
        let pos = (8 - prefix_len % 8) % 8;
        let ctxt = Context::new(inner.header.endian, pos);
        let data = Data::new(&buf[..], ctxt);

        match data.deserialize::<Variant>() {
            Ok((value, _consumed)) => Some(Self::short_value_to_string(&value)),
            Err(err) => {
                if let Ok(_)=data.deserialize::<()>() {
                    return Some("".into())
                }
                warn!(error=%err, "invalid D-Bus message contents");
                None
            }
        }
    }

    fn short_value_to_string(value: &Variant) -> String {
        return match value {
            Variant::Array(inner) => {
                let fields:Vec<String>=inner.iter().map(|v| Self::short_value_to_string(v)).collect();
                let f=fields.join(",");
                format!("[{f}]")
            }
            Variant::Bool(v) => format!("{v}"),
            Variant::Dict(inner) => {
                let parts:Vec<String>=inner.iter().map(|(k,v)| format!("{}={}", Self::short_value_to_string(k), Self::short_value_to_string(v))).collect();
                let f=parts.join(",");
                format!("{{{f}}}")
            }
            Variant::Fd(v) => format!("[{v}]"),
            Variant::F64(v) => format!("{v}"),
            Variant::I16(v) => format!("{v}"),
            Variant::I32(v) => format!("{v}"),
            Variant::I64(v) => format!("{v}"),
            Variant::ObjectPath(p) => format!("{p}"),
            Variant::Signature(v) => format!("{v}"),
            Variant::Str(v) => format!("{v}"),
            Variant::Structure(inner) => {
                let fields:Vec<String>=inner.fields().iter().map(|v| Self::short_value_to_string(v)).collect();
                let f=fields.join(",");
                format!("{{{f}}}")
            }
            Variant::U8(v) => format!("{v}"),
            Variant::U16(v) => format!("{v}"),
            Variant::U32(v) => format!("{v}"),
            Variant::U64(v) => format!("{v}"),
            Variant::Variant(inner) => {
                Self::short_value_to_string(&inner)
            }
        }
    }

    ///
    /// If the message is an org.freedesktop.DBus::AddMatch or RemoveMatch call, return the match rule as a hash map
    /// note that string values are enclosed in single quotes
    ///
    pub fn get_add_remove_match_rule(&self) -> Option<HashMap<String, String>> {
        let header=&self.inner.read().unwrap().header;
        if header.message_type==MessageType::MethodCall &&
            let Some(dest)=header.destination() && dest=="org.freedesktop.DBus" &&
            let Some(path)=header.path() && path=="/org/freedesktop/DBus" &&
            let Some(iface)=header.interface() && iface=="org.freedesktop.DBus" &&
            let Some(member)=header.member() && (member=="AddMatch" || member=="RemoveMatch") {
                // refer to https://dbus.freedesktop.org/doc/dbus-specification.html#bus-messages-add-match
            match self.get_body_as::<String>() {
                Ok(rule) => {
                    let parts=rule.split(",");
                    let res:HashMap<String, String>=parts.into_iter().filter_map(|item| {
                        let mut parts=item.split("=");
                        let k=parts.next();
                        let v=parts.next();
                        let remain=parts.next();
                        if let Some(k)=k && let Some(v)=v && remain==None {
                            Some((String::from(k), String::from(v)))
                        } else {
                            warn!(module="DBusMessage", context="get_add_remove_match_rule", msg=%self, error="malformed AddMatch rule", "while parsing key value '{item}'");
                            None
                        }
                    }).collect();
                    return Some(res)
                }
                Err(err) => {
                    warn!(module="DBusMessage", context="get_add_remove_match_rule", msg=%self, error=%err, "could not get rule for AddMatch()");
                    return None
                }
            }
        }
        None
    }

    ///
    /// If the message is a org.freedesktop.DBus::StartServiceByName call, return name of the service to be started
    ///
    pub fn get_start_service_by_name_arg(&self) -> Option<String> {
        let header=&self.inner.read().unwrap().header;
        if header.message_type==MessageType::MethodCall &&
            let Some(dest)=header.destination() && dest=="org.freedesktop.DBus" &&
            let Some(path)=header.path() && path=="/org/freedesktop/DBus" &&
            let Some(iface)=header.interface() && iface=="org.freedesktop.DBus" &&
            let Some(member)=header.member() && member=="StartServiceByName" {
            // refer to https://dbus.freedesktop.org/doc/dbus-specification.html#bus-messages-start-service-by-name
            match self.get_body_as::<String>() {
                Ok(name) => return Some(name),
                Err(err) => {
                    warn!(module="DBusMessage", context="get_add_match_rule", msg=%self, error=%err, "could not get service name for StartServiceByName()");
                    return None
                }
            }
        }
        None
    }

    ///
    /// If the message is a org.freedesktop.DBus::GetNameOwner call, return name to get the owner of
    ///
    pub fn get_name_owner_arg(&self) -> Option<String> {
        let header=&self.inner.read().unwrap().header;
        if header.message_type==MessageType::MethodCall &&
            let Some(dest)=header.destination() && dest=="org.freedesktop.DBus" &&
            let Some(path)=header.path() && path=="/org/freedesktop/DBus" &&
            let Some(iface)=header.interface() && iface=="org.freedesktop.DBus" &&
            let Some(member)=header.member() && member=="GetNameOwner" {
            // refer to https://dbus.freedesktop.org/doc/dbus-specification.html#bus-messages-get-name-owner
            match self.get_body_as::<String>() {
                Ok(name) => return Some(name),
                Err(err) => {
                    warn!(module="DBusMessage", context="get_name_owner_arg", msg=%self, error=%err, "could not get queried name for GetNameOwner()");
                    return None
                }
            }
        }
        None
    }

    ///
    /// If the message is a org.freedesktop.DBus::NameHasOwner call, return name argument
    ///
    pub fn get_name_has_owner_arg(&self) -> Option<String> {
        let header=&self.inner.read().unwrap().header;
        if header.message_type==MessageType::MethodCall &&
            let Some(dest)=header.destination() && dest=="org.freedesktop.DBus" &&
            let Some(path)=header.path() && path=="/org/freedesktop/DBus" &&
            let Some(iface)=header.interface() && iface=="org.freedesktop.DBus" &&
            let Some(member)=header.member() && member=="NameHasOwner" {
            // refer to https://dbus.freedesktop.org/doc/dbus-specification.html
            match self.get_body_as::<String>() {
                Ok(name) => return Some(name),
                Err(err) => {
                    warn!(module="DBusMessage", context="get_name_owner_arg", msg=%self, error=%err, "could not get queried name for NameHasOwner()");
                    return None
                }
            }
        }
        None
    }

    ///
    /// If the message is a GetAll call, return name to get the owner of
    ///
    pub fn get_all_properties_arg(&self, destination:&str, object_path:Option<&str>) -> Option<String> {
        let header=&self.inner.read().unwrap().header;
        if header.message_type==MessageType::MethodCall &&
            let Some(dest)=header.destination() && dest==destination &&
            let Some(path)=header.path() &&
            let Some(iface)=header.interface() && iface=="org.freedesktop.DBus.Properties" &&
            let Some(member)=header.member() && member=="GetAll" {
            let mut ret_name=false;
            if let Some(object_path)=object_path && object_path==path {
                ret_name=true
            }
            else if object_path==None {
                ret_name=true
            }
            if ret_name {
                // refer to https://dbus.freedesktop.org/doc/dbus-specification.html#bus-messages-get-name-owner
                match self.get_body_as::<String>() {
                    Ok(name) => return Some(name),
                    Err(err) => {
                        warn!(module="DBusMessage", context="get_all_properties_arg", msg=%self, error=%err, "could not get queried interface for GetAll()");
                        return None
                    }
                }
            }
            return None
        }
        None
    }
}

impl Display for DBusMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header=&self.inner.read().unwrap().header;
        match self.fds {
            Some(ref fds) if fds.len()>0 => {
                let s:Vec<String>=fds.iter().map(|fd| format!("{}", fd.as_raw_fd())).collect();
                write!(f, "{}, FDS:[{}]", header, s[..].join(","))
            }
            _ => write!(f, "{}", header)
        }
    }
}

fn recompute_inner(inner: &mut Inner) -> Result<()>{
    if inner.dirty {
        let blen=inner.body_length;
        let mut bytes=inner.header.to_bytes(blen)?;
        let body_offset=bytes.len();
        bytes.extend_from_slice(&inner.wire_data[inner.body_offset..]);
        inner.wire_data=bytes;
        inner.body_offset=body_offset;
        inner.dirty=false;
    }
    Ok(())
}

impl SocketMessage for DBusMessage {
    fn to_raw<'a>(&'a self) -> Result<(Cow<'a, [u8]>, Vec<Arc<OwnedFd>>)> {
        let fds=match self.fds.as_ref() {
            Some(fds) => fds.clone(),
            None => vec![]
        };
        let mut inner=self.inner.write().unwrap();
        recompute_inner(&mut inner)?;
        Ok((Cow::Owned(inner.wire_data.clone()), fds))
    }

    fn from_raw(bytes: &[u8]) -> Result<Option<Self>>
    where
        Self:Sized {
        DBusMessage::parse(bytes)
    }

    fn set_fds(&mut self, fds: Vec<Arc<OwnedFd>>) {
        if fds.len()>0 {
            self.fds=Some(fds.into())
        }
        else {
            self.fds=None
        }
    }

    fn len(&self) -> Result<usize> {
        let mut inner=self.inner.write().unwrap();
        recompute_inner(&mut inner)?;
        Ok(inner.wire_data.len())
    }
}

pub fn hello() -> DBusMessage {
    let raw=b"l\x01\x00\x01\x00\x00\x00\x00\x01\x00\x00\x00n\x00\x00\x00\x01\x01o\x00\x15\x00\x00\x00/org/freedesktop/DBus\x00\x00\x00\x02\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\x06\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\x03\x01s\x00\x05\x00\x00\x00Hello\x00\x00\x00";
    DBusMessage::parse(&raw[..]).unwrap().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::OwnedVariant;

    fn bytes_to_string(data: &[u8]) -> String {
        let mut res = String::new();
        for &b in data {
            if b.is_ascii_graphic() || b == b' ' {
                res.push(b as char)
            } else {
                res.push_str(&format!("\\x{:02X}", b))
            }
        }
        res
    }

    #[test]
    fn parse_messages() {
        let raw=b"l\x01\x00\x01\x00\x00\x00\x00\x01\x00\x00\x00n\x00\x00\x00\x01\x01o\x00\x15\x00\x00\x00/org/freedesktop/DBus\x00\x00\x00\x02\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\x06\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00\x03\x01s\x00\x05\x00\x00\x00Hello\x00\x00\x00";
        let msg=DBusMessage::parse(&raw[..]).unwrap().unwrap();
        println!("msg: {msg}");
        assert_eq!(msg.contents_str().unwrap(), "");

        let raw=b"l\x01\x00\x01\\\x00\x00\x00\x12\x00\x00\x00\x8e\x00\x00\x00\x01\x01o\x00\x1f\x00\x00\x00/org/freedesktop/portal/desktop\x00\x02\x01s\x00!\x00\x00\x00org.freedesktop.portal.ScreenCast\x00\x00\x00\x00\x00\x00\x00\x06\x01s\x00\x05\x00\x00\x00:1.90\x00\x00\x00\x08\x01g\x00\x05a{sv}\x00\x00\x00\x00\x00\x00\x03\x01s\x00\x0d\x00\x00\x00CreateSession\x00\x00\x00T\x00\x00\x00\x00\x00\x00\x00\x14\x00\x00\x00session_handle_token\x00\x01s\x00\x0b\x00\x00\x00py238214253\x00\x00\x00\x00\x00\x0c\x00\x00\x00handle_token\x00\x01s\x00\x0b\x00\x00\x00py569533855\x00";
        let msg=DBusMessage::parse(&raw[..]).unwrap().unwrap();
        println!("msg: {msg}");
        assert_eq!(msg.contents_str().unwrap(), "{handle_token=py569533855,session_handle_token=py238214253}");
        let c=msg.get_body_as::<HashMap<String,OwnedVariant>>().unwrap();
        println!("contents: {c:?}");
    }

    #[test]
    fn mod_message() {
        let raw=b"l\x02\x01\x01\x00\x00\x00\x00\x03\x00\x00\x005\x00\x00\x00\x06\x01s\x00\x06\x00\x00\x00:1.307\x00\x00\x05\x01u\x00\x02\x00\x00\x00\x07\x01s\x00\x14\x00\x00\x00org.freedesktop.DBus\x00\x00\x00\x00";
        let mut msg=DBusMessage::parse(&raw[..]).unwrap().unwrap();
        println!("msg: {msg}");
        assert_eq!(msg.destination(), Some(":1.307".into()));
        assert_eq!(msg.sender(), Some("org.freedesktop.DBus".into()));

        let new_destination=String::from(":1.308");
        let new_sender=String::from("org.same.length.DBus");

        msg.set_destination(&new_destination).unwrap();
        println!("init: {}", bytes_to_string(raw));
        let (raw_mod, _)=msg.to_raw().unwrap();
        println!("mod: {}", bytes_to_string(raw_mod.as_ref()));
        let msg_mod=DBusMessage::parse(&raw_mod[..]).unwrap().unwrap();
        assert_eq!(msg_mod.destination(), Some(new_destination.clone()));
        assert_eq!(msg_mod.sender(), Some("org.freedesktop.DBus".into()));
        println!("msg: {msg_mod}");

        msg.set_sender(&new_sender).unwrap();
        let (raw_mod, _)=msg.to_raw().unwrap();
        println!("mod: {}", bytes_to_string(raw_mod.as_ref()));
        let msg_mod=DBusMessage::parse(&raw_mod[..]).unwrap().unwrap();
        assert_eq!(msg_mod.destination(), Some(new_destination));
        assert_eq!(msg_mod.sender(), Some(new_sender));
        println!("msg_mod: {msg_mod}");

        let new_destination=String::from(":2.12578");
        let new_sender=String::from("org.short");

        msg.set_destination(&new_destination).unwrap();
        msg.set_sender(&new_sender).unwrap();
        let (raw_mod, _)=msg.to_raw().unwrap();
        let msg_mod=DBusMessage::parse(&raw_mod[..]).unwrap().unwrap();
        assert_eq!(msg_mod.destination(), Some(new_destination));
        assert_eq!(msg_mod.sender(), Some(new_sender));
        println!("msg_mod: {msg_mod}");

        let new_destination=String::from(":2.12578");
        let new_sender=String::from("org.way.looooooooonger.name");

        msg.set_destination(&new_destination).unwrap();
        msg.set_sender(&new_sender).unwrap();
        let (raw_mod, _)=msg.to_raw().unwrap();
        let msg_mod=DBusMessage::parse(&raw_mod[..]).unwrap().unwrap();
        assert_eq!(msg_mod.destination(), Some(new_destination));
        assert_eq!(msg_mod.sender(), Some(new_sender));
        println!("msg_mod: {msg_mod}");
    }

    #[test]
    fn screenshare_session () {
        let raw=b"l\x04\x01\x01^\x00\x00\x00\x8f\x04\x00\x00\xb6\x00\x00\x00\x01\x01o\x00:\x00\x00\x00/org/freedesktop/portal/desktop/request/1_325/py1760392225\x00\x00\x00\x00\x00\x00\x02\x01s\x00\x1e\x00\x00\x00org.freedesktop.portal.Request\x00\x00\x06\x01s\x00\x06\x00\x00\x00:1.325\x00\x00\x08\x01g\x00\x06ua{sv}\x00\x00\x00\x00\x00\x03\x01s\x00\x08\x00\x00\x00Response\x00\x00\x00\x00\x00\x00\x00\x00\x07\x01s\x00\x05\x00\x00\x00:1.80\x00\x00\x00\x00\x00\x00\x00V\x00\x00\x00\x0e\x00\x00\x00session_handle\x00\x01s\x00\x00\x009\x00\x00\x00/org/freedesktop/portal/desktop/session/1_325/py633542562\x00";
        let mut msg=DBusMessage::parse(&raw[..]).unwrap().unwrap();
        println!("msg:     {msg}");
        let new_path=String::from("/org/freedesktop/portal/desktop/session/1_326/py633542562");
        msg.set_path(&new_path).unwrap();
        println!("msg_mod: {msg}");
        assert_eq!(msg.path(), Some(new_path.clone()));

        let (raw_mod, _)=msg.to_raw().unwrap();
        let msg_mod=DBusMessage::parse(&raw_mod[..]).unwrap().unwrap();
        println!("msg_mod: {msg_mod}");
        assert_eq!(msg_mod.path(), Some(new_path));
    }

    #[test]
    fn mod_contents () {
        let raw=b"l\x04\x01\x01^\x00\x00\x00\x8f\x04\x00\x00\xb6\x00\x00\x00\x01\x01o\x00:\x00\x00\x00/org/freedesktop/portal/desktop/request/1_325/py1760392225\x00\x00\x00\x00\x00\x00\x02\x01s\x00\x1e\x00\x00\x00org.freedesktop.portal.Request\x00\x00\x06\x01s\x00\x06\x00\x00\x00:1.325\x00\x00\x08\x01g\x00\x06ua{sv}\x00\x00\x00\x00\x00\x03\x01s\x00\x08\x00\x00\x00Response\x00\x00\x00\x00\x00\x00\x00\x00\x07\x01s\x00\x05\x00\x00\x00:1.80\x00\x00\x00\x00\x00\x00\x00V\x00\x00\x00\x0e\x00\x00\x00session_handle\x00\x01s\x00\x00\x009\x00\x00\x00/org/freedesktop/portal/desktop/session/1_325/py633542562\x00";
        let mut msg=DBusMessage::parse(&raw[..]).unwrap().unwrap();
        println!("msg:     {}", msg.contents_str().unwrap());
        let (data_u32, mut data_v)=msg.get_body_as::<(u32, Vec<(String, OwnedVariant)>)>().unwrap();
        println!("data_u32= {data_u32}");
        println!("data_v= {data_v:?}");
        let bin1=msg.to_raw().unwrap().0;
        println!("BIN1: {}", bytes_to_string(&bin1));

        for (key, value) in data_v.iter_mut() {
            if key=="session_handle" {
            let v=value.downcast_ref::<&str>().unwrap();
                let nstr=v.replace("1_325", "1_326");
                *value=Variant::new(&nstr).try_into_owned().unwrap();
            }
        }
        println!("data_v= {data_v:?}");
        msg.set_body_as::<(u32, Vec<(String, OwnedVariant)>)>(&(data_u32, data_v)).unwrap();
        println!("msg:     {}", msg.contents_str().unwrap());
        let bin2=msg.to_raw().unwrap().0;

        println!("BIN2: {}", bytes_to_string(&bin2));
    }

    #[test]
    fn debug() {
        let raw=b"l\x04\x01\x01]\x00\x00\x00\x19\x05\x00\x00\xB6\x00\x00\x00\x01\x01o\x009\x00\x00\x00/org/freedesktop/portal/desktop/request/1_352/py842205586\x00\x00\x00\x00\x00\x00\x00\x02\x01s\x00\x1E\x00\x00\x00org.freedesktop.portal.Request\x00\x00\x06\x01s\x00\x06\x00\x00\x00:1.352\x00\x00\x08\x01g\x00\x06ua{sv}\x00\x00\x00\x00\x00\x03\x01s\x00\x08\x00\x00\x00Response\x00\x00\x00\x00\x00\x00\x00\x00\x07\x01s\x00\x05\x00\x00\x00:1.80\x00\x00\x00\x00\x00\x00\x00U\x00\x00\x00\x0E\x00\x00\x00session_handle\x00\x01s\x00\x00\x008\x00\x00\x00/org/freedesktop/portal/desktop/session/1_1/py1327221631\x00";
        let msg=DBusMessage::parse(raw).unwrap().unwrap();
        let body_length=msg.body_len();
        let body_offset=msg.header_len();
        println!("PARSED, body_length={body_length}, body_offset={body_offset}");
        println!("header= {}", bytes_to_string(&raw[..body_offset]));
        println!("body= {}", bytes_to_string(&raw[body_offset..body_offset+body_length as usize]));
        assert_eq!(body_offset+body_length as usize, raw.len());

        let (raw2, _)=msg.to_raw().unwrap();
        println!("raw =>  {}", bytes_to_string(raw));
        println!("raw2 => {}", bytes_to_string(&raw2));
        assert_eq!(raw.len(), raw2.len());

        let msg2=DBusMessage::parse(&raw2).unwrap().unwrap();
        println!("signature: {}", msg.signature());
        assert_eq!(msg.signature(), msg2.signature());
        let body_length2=msg2.body_len();
        let body_offset2=msg2.header_len();
        println!("PARSED, body_length={body_length}, body_offset={body_offset}");
        println!("header= {}", bytes_to_string(&raw2[..body_offset2]));
        println!("body= {}", bytes_to_string(&raw2[body_offset2..body_offset2+body_length2 as usize]));
        assert_eq!(&raw[..body_length as usize], &raw2[..body_length2 as usize]);
        assert_eq!(&raw[..body_offset], &raw2[..body_offset2]);
        assert_eq!(body_offset2+body_length2 as usize, raw2.len());
    }
}
