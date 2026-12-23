//!
//! D-Bus message header handling
//!

use anyhow::Result;
use padsi::trace::warn;
use zbus::{ObjectPath, Signature, OwnedVariant, wire::Endian, Variant};
use std::fmt::{self, Display};
use zbus::wire::serialized::{Context, Data};

use super::header_field::HeaderFieldsArray;

#[derive(Debug)]
pub enum ParseError {
    TooShort,
    InvalidByteOrder(u8),
    InvalidMessageType(u8),
    InvalidProtocolVersion(u8),
    InvalidSerial,
    Zvariant(zbus::Error),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl From<zbus::Error> for ParseError {
    fn from(e: zbus::Error) -> Self {
        Self::Zvariant(e)
    }
}

//
// Well-known calls the router may intercept to maintain its state
//
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WellKnownCall {
    Hello,
    GetNameOwner,
    AddMatch,
    RemoveMatch,
    StartServiceByName
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageType {
    MethodCall,
    MethodReturn,
    ReplyError,
    Signal,
}

impl TryFrom<u8> for MessageType {
    type Error = ParseError;

    fn try_from(variant: u8) -> Result<Self, Self::Error> {
        match variant {
            1 => Ok(Self::MethodCall),
            2 => Ok(Self::MethodReturn),
            3 => Ok(Self::ReplyError),
            4 => Ok(Self::Signal),
            _ => Err(ParseError::InvalidMessageType(variant)),
        }
    }
}

impl From<MessageType> for u8 {
    fn from(variant: MessageType) -> Self {
        match variant {
            MessageType::MethodCall => 1,
            MessageType::MethodReturn => 2,
            MessageType::ReplyError => 3,
            MessageType::Signal => 4
        }
    }
}

#[repr(u8)]
pub enum MessageFlags {
    /// This message does not expect method return replies or error replies, even if it is of a
    /// type that can have a reply; the reply should be omitted.
    ///
    /// Note that `MessageType::MethodCall` is the only message type currently defined in the
    /// specification that can expect a reply, so the presence or absence of this flag in the other
    /// three message types that are currently documented is meaningless: replies to those message
    /// types should not be sent, whether this flag is present or not.
    NoReplyExpected = 0x1,
    /// The bus must not launch an owner for the destination name in response to this message.
    NoAutoStart = 0x2,
    /// This flag may be set on a method call message to inform the receiving side that the caller
    /// is prepared to wait for interactive authorization, which might take a considerable time to
    /// complete. For instance, if this flag is set, it would be appropriate to query the user for
    /// passwords or confirmation via Polkit or a similar framework.
    AllowInteractiveAuth = 0x4,
}

#[derive(Debug,Clone)]
pub struct MessageHeader {
    pub endian: Endian,
    pub message_type: MessageType,
    pub flags: u8,
    pub protocol_version: u8,
    pub serial: u32,

    fields: Vec<(u8, OwnedVariant)>
}

impl MessageHeader {
    pub fn parse(blob: &[u8]) -> Result<(Self, u32, usize), ParseError> {
        // Refer to https://dbus.freedesktop.org/doc/dbus-specification.html#message-protocol-marshaling
        // The fixed portion of a D-Bus header is:
        //
        //   byte  0: byte order
        //   byte  1: message type
        //   byte  2: flags
        //   byte  3: protocol version
        //   u32   4: body length
        //   u32   8: serial
        //   ARRAY of STRUCT of (BYTE,VARIANT)
        //
        if blob.len() < 16 {
            return Err(ParseError::TooShort);
        }

        let endian = match blob[0] {
            b'l' => Endian::Little,
            b'B' => Endian::Big,
            other => return Err(ParseError::InvalidByteOrder(other)),
        };

        let ctxt = Context::new(endian, 0);
        let data = Data::new(blob, ctxt);

        let (header, bytes_read) = match data
            .deserialize::<(u8, u8, u8, u8, u32, u32, Vec<(u8, OwnedVariant)>)>() {
                Ok(v) => v,
                Err(err) => {
                    warn!(context="deserialize", error=%err);
                    return Err(ParseError::TooShort)
                }
            };
        let (
            byte_order,
            message_type,
            flags,
            protocol_version,
            body_length,
            serial,
            fields,
        ) = header;

        // 8 bytes alignment
        let header_size=bytes_read.checked_add ((8 - (bytes_read %8))%8).ok_or(ParseError::TooShort)?;

        // Check that the variant zvariant decoded agrees with our
        // preliminary byte-order check.
        debug_assert_eq!(byte_order, blob[0]);

        if protocol_version != 1 {
            return Err(ParseError::InvalidProtocolVersion(protocol_version));
        }

        if serial == 0 {
            return Err(ParseError::InvalidSerial);
        }

        let message_type = MessageType::try_from(message_type)?;

        let body_end = header_size
            .checked_add(body_length as usize)
            .ok_or(ParseError::TooShort)?;

        if body_end > blob.len() {
            return Err(ParseError::TooShort);
        }

        Ok((MessageHeader {
            endian,
            message_type,
            flags,
            protocol_version,
            serial,
            fields
        }, body_length, header_size))
    }

    pub fn has_flag(&self, flag:MessageFlags) -> bool {
        self.flags & flag as u8 != 0
    }

    ///
    /// Get the OwnedVariant for the specified code (refer to https://dbus.freedesktop.org/doc/dbus-specification.html#message-protocol-messages)
    ///
    fn field_variant(&self, code:u8) -> Option<&OwnedVariant> {
        self.fields.iter().find_map(|(c, v)| match *c==code {
            true => Some(v),
            false => None
        })
    }

    ///
    /// Get the mutable OwnedVariant for the specified code (refer to https://dbus.freedesktop.org/doc/dbus-specification.html#message-protocol-messages)
    ///
    fn field_variant_mut(&mut self, code:u8) -> Option<&mut OwnedVariant> {
        self.fields.iter_mut().find_map(|(c, v)| match *c==code {
            true => Some(v),
            false => None
        })
    }

    ///
    /// Get the PATH header field: the object to send a call to, or the object a signal is emitted from
    ///
    pub fn path(&self) -> Option<String> {
        match self.field_variant(1u8) {
            Some(v) => match v.downcast_ref::<ObjectPath>() {
                Ok(o) => Some(o.as_str().into()),
                Err(err) => {
                    warn!("could not decode PATH field '{v:?}' ({err}), ignoring");
                    None
                }
            }
            None => None
        }
    }

    ///
    /// Set the path, returns true if it was actually set/changed
    ///
    pub fn set_path(&mut self, path: &str) -> Result<bool> {
        let nvariant=Variant::new(ObjectPath::try_from(path)?).try_into_owned()?;
        match self.field_variant_mut(1u8) {
            Some(v) => {
                match v.downcast_ref::<ObjectPath>() {
                    Ok(o) => {
                        if o.as_str()==path {
                            Ok(false)
                        }
                        else {
                            *v=nvariant;
                            Ok(true)
                        }
                    }
                    Err(err) => {
                        warn!("could not decode PATH field '{v:?}' ({err}), ignoring");
                        *v=nvariant;
                        Ok(true)
                    }
                }
            }
            None => {
                self.fields.push((1u8, nvariant));
                Ok(true)
            }
        }
    }

    ///
    /// Get the INTERFACE header field: the interface to invoke a method call on,
    /// or that a signal is emitted from. Optional for method calls, required for signals.
    ///
    pub fn interface(&self) -> Option<&str> {
        match self.field_variant(2u8) {
            Some(v) => {
                match v.try_into() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        warn!("could not decode INTERFACE field, ignoring");
                        None
                    }
                }
            }
            None => None
        }
    }

    ///
    /// Get the MEMBER header field: either the method name or signal name.
    ///
    pub fn member(&self) -> Option<&str> {
        match self.field_variant(3u8) {
            Some(v) => {
                match v.try_into() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        warn!("could not decode MEMBER field, ignoring");
                        None
                    }
                }
            }
            None => None
        }
    }

    /// Identify a well kown function from the member field
    pub fn well_known(&self) -> Option<WellKnownCall> {
        if self.message_type != MessageType::MethodCall {
            return None;
        }
        let dest = self.destination()?;
        let path = self.path()?;
        let iface = self.interface()?;
        let member = self.member()?;

        // Standard D-Bus daemon calls.
        if dest == "org.freedesktop.DBus"
            && path == "/org/freedesktop/DBus"
            && iface == "org.freedesktop.DBus" {
            return match member {
                "Hello" => Some(WellKnownCall::Hello),
                "GetNameOwner" => Some(WellKnownCall::GetNameOwner),
                "AddMatch" => Some(WellKnownCall::AddMatch),
                "RemoveMatch" => Some(WellKnownCall::RemoveMatch),
                "StartServiceByName" => Some(WellKnownCall::StartServiceByName),
                _ => None,
            }
        }
        None
    }

    /// Get the ERROR_NAME header field: the name of the error that occurred, for errors.
    // pub fn error_name(&self) -> Option<&str> {
    //     match self.field_variant(4u8) {
    //         Some(v) => {
    //             match v.try_into() {
    //                 Ok(v) => Some(v),
    //                 Err(_) => {
    //                     warn!("could not decode ERROR_NAME field, ignoring");
    //                     None
    //                 }
    //             }
    //         }
    //         None => None
    //     }
    // }

    /// Get the REPLY_SERIAL header field:tThe serial number of the message this message is a reply to
    pub fn reply_serial(&self) -> Option<u32> {
        match self.field_variant(5u8) {
            Some(v) => {
                match v.try_into() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        warn!("could not decode REPLY_SERIAL field, ignoring");
                        None
                    }
                }
            }
            None => None
        }
    }

    /// Get the DESTINATION header field: the name of the connection this message is intended for
    pub fn destination(&self) -> Option<&str> {
        match self.field_variant(6u8) {
            Some(v) => {
                match v.try_into() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        warn!("could not decode DESTINATION field, ignoring");
                        None
                    }
                }
            }
            None => None
        }
    }

    ///
    /// Set the destination, returns true if it was actually set/changed
    ///
    pub fn set_destination(&mut self, destination: &str) -> Result<bool> {
        let nvariant=Variant::new(destination).try_into_owned()?;
        match self.field_variant_mut(6u8) {
            Some(v) => {
                match v.downcast_ref::<&str>() {
                    Ok(o) => {
                        if o==destination {
                            Ok(false)
                        }
                        else {
                            *v=nvariant;
                            Ok(true)
                        }
                    }
                    Err(err) => {
                        warn!("could not decode DESTINATION field '{v:?}' ({err}), ignoring");
                        *v=nvariant;
                        Ok(true)
                    }
                }
            }
            None => {
                self.fields.push((6u8, nvariant));
                Ok(true)
            }
        }
    }

    /// Get the SENDER header field: unique name of the sending connection (like "org.freedesktop.DBus" or ":1.2")
    pub fn sender(&self) -> Option<&str> {
        match self.field_variant(7u8) {
            Some(v) => {
                match v.try_into() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        warn!("could not decode SENDER field, ignoring");
                        None
                    }
                }
            }
            None => None
        }
    }

    ///
    /// Set the destination, returns true if it was actually set/changed
    ///
    pub fn set_sender(&mut self, sender: &str) -> Result<bool> {
        let nvariant=Variant::new(sender).try_into_owned()?;
        match self.field_variant_mut(7u8) {
            Some(v) => {
                match v.downcast_ref::<&str>() {
                    Ok(o) => {
                        if o==sender {
                            Ok(false)
                        }
                        else {
                            *v=nvariant;
                            Ok(true)
                        }
                    }
                    Err(err) => {
                        warn!("could not decode SENDER field '{v:?}' ({err}), ignoring");
                        *v=nvariant;
                        Ok(true)
                    }
                }
            }
            None => {
                self.fields.push((7u8, nvariant));
                Ok(true)
            }
        }
    }

    /// Get the SIGNATURE header field: the signature of the message body.
    /// If omitted, it is assumed to be the empty signature "" (i.e. the body must be 0-length)
    pub fn signature(&self) -> String {
        match self.field_variant(8u8) {
            Some(v) => {
                match v.downcast_ref::<Signature>() {
                    Ok(s) => {
                        s.to_string()
                    }
                    Err(_) => String::from("")
                }
            }
            None => String::from("")
        }
    }

    /// Get the UNIX_FDS header field: the number of Unix file descriptors that accompany the message.
    /// If omitted, it is assumed that no Unix file descriptors accompany the message.
    // pub fn nb_unix_fds(&self) -> u32 {
    //     match self.field_variant(9u8) {
    //         Some(v) => {
    //             match v.try_into() {
    //                 Ok(v) => v,
    //                 Err(_) => {
    //                     warn!("could not decode UNIX_FDS field, ignoring");
    //                     0
    //                 }
    //             }
    //         }
    //         None => 0
    //     }
    // }

    ///
    ///  Get the header as bytes (alignmed to an 8bytes boundary), ready to be sent over to the wire
    ///
    pub fn to_bytes(&mut self, body_length: u32) -> Result<Vec<u8>> {
        let header_data:(u8, u8, u8, u8, u32, u32, HeaderFieldsArray)=(
            match self.endian {
                Endian::Big => b'B',
                Endian::Little => b'l'
            },
            self.message_type.into(),
            self.flags,
            self.protocol_version,
            body_length,
            self.serial,
            HeaderFieldsArray::new(&self.fields)
        );
        let ctxt = Context::new(self.endian, 0);
        let fixed_data = zbus::wire::to_bytes(ctxt, &header_data)?;
        let mut bytes: Vec<u8>=fixed_data.bytes().into();

        // add padding to align to 8 bytes
        let hlen=bytes.len();
        let padding_len=(8 - (hlen % 8)) % 8;
        for _ in 0..padding_len {
            bytes.push(0)
        }
        Ok(bytes)
    }
}

impl Display for MessageHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut descr:String=String::from("");
        if let Some(s)=self.sender() && !s.is_empty(){
            descr.push_str(&format!("from {s} "))
        }
        if ! self.signature().is_empty() {
            descr.push_str(&format!("[{}] ", self.signature()));
        }
        if self.has_flag(MessageFlags::NoReplyExpected) && self.message_type==MessageType::MethodCall {
            descr.push_str("no_reply_expected ");
        }
        if self.has_flag(MessageFlags::AllowInteractiveAuth) {
            descr.push_str("allow_interactive_auth ");
        }
        if self.has_flag(MessageFlags::NoAutoStart) {
            descr.push_str("no_autostart ");
        }

        if let Some(dest)=self.destination() {
            descr.push_str(&format!("to {dest} "))
        }
        else {
            descr.push_str(&format!("NO_DEST "))
        }

        if let Some(s)=self.path() {
            descr.push_str(&format!("{s} "))
        }

        match self.interface() {
            Some(i) => {
                match self.member() {
                    Some(m) => descr.push_str(&format!("{i}::{m}()")),
                    None => descr.push_str(i),
                }
                descr.push(' ');
            }
            None => {
                if let Some(m)=self.member() {
                    descr.push_str(&format!("NO_INTERFACE::{m}()"));
                    descr.push(' ');
                }
            }
        }

        if let Some(rs)=self.reply_serial() {
            descr.push_str(&format!("for #{rs}"));
        }

        match self.message_type {
            MessageType::MethodCall => write!(f, "#{} CALL {descr}", self.serial),
            MessageType::MethodReturn => write!(f, "#{} REPLY {descr}", self.serial),
            MessageType::ReplyError => write!(f, "#{} REPLY_ERROR {descr}", self.serial),
            MessageType::Signal => write!(f, "#{} SIGNAL {descr}", self.serial)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_to_string(data: &[u8]) -> String {
        let mut res = String::new();
        let mut last_is_bin = false;
        for &b in data {
            if b.is_ascii_graphic() || b == b' ' {
                if last_is_bin {
                    res.push(' ');
                    last_is_bin = false
                }
                res.push(b as char);
            } else {
                res.push_str(&format!(" {:02X}", b));
                last_is_bin = true
            }
        }
        res
    }

    // test that the deserialization/serialization of the header will yield the same result
    #[test]
    fn header_serde() {
        // full message
        let blob=b"l\x04\x01\x01]\x00\x00\x00\x19\x05\x00\x00\xB6\x00\x00\x00\x01\x01o\x009\x00\x00\x00/org/freedesktop/portal/desktop/request/1_352/py842205586\x00\x00\x00\x00\x00\x00\x00\x02\x01s\x00\x1E\x00\x00\x00org.freedesktop.portal.Request\x00\x00\x06\x01s\x00\x06\x00\x00\x00:1.352\x00\x00\x08\x01g\x00\x06ua{sv}\x00\x00\x00\x00\x00\x03\x01s\x00\x08\x00\x00\x00Response\x00\x00\x00\x00\x00\x00\x00\x00\x07\x01s\x00\x05\x00\x00\x00:1.80\x00\x00\x00\x00\x00\x00\x00U\x00\x00\x00\x0E\x00\x00\x00session_handle\x00\x01s\x00\x00\x008\x00\x00\x00/org/freedesktop/portal/desktop/session/1_1/py1327221631\x00";
        let (mut header, body_length, header_length)=MessageHeader::parse(blob).unwrap();
        println!("BLOB:  {}", bytes_to_string(blob));
        let sblob=header.to_bytes(body_length).unwrap();
        println!("SBLOB: {}", bytes_to_string(&sblob));
        assert_eq!(sblob, &blob[..header_length as usize]);
    }
}
