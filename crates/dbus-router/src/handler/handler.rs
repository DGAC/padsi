use std::collections::HashMap;
use crate::dbus_message::DBusMessage;
use crate::client::RemoteInfo;

#[derive(Clone,Debug,Copy,PartialEq,Eq,Hash)]
pub enum RemoteType {
    DEFAULT, // "default" (zone's) D-Bus service
    OTHER // "other" (host's) D-Bus service
}

impl RemoteType {
    pub fn friendly_name(&self) -> &'static str {
        match self {
            Self::DEFAULT => "default-dbus",
            Self::OTHER => "other-dbus"
        }
    }
}

///
/// Trait which all the D-Bus message handlers need to implement
/// Handlers can have an internal state per client and remotes combination
///
pub trait Handler: Send + Sync {
    /// Handle a message from the client, and optionaly decides where the message
    /// should be sent to
    fn process_message_from_client(&mut self, client_dbus_name: Option<&String>, remotes: &HashMap<RemoteType, RemoteInfo>, msg:&mut DBusMessage) -> Option<RemoteType>;

    /// Handle a message from a remote, returns true if the message has been
    /// handled.
    fn process_message_from_remote(&mut self, client_dbus_name: &str, remote: RemoteType, remotes: &HashMap<RemoteType, RemoteInfo>, msg:&mut DBusMessage) -> bool;
}

///
/// Trait which instanciate handlers for a client and remotes
///
pub trait HandlerFactory {
    fn create(&self) -> Box<dyn Handler + Send + Sync>;
}
