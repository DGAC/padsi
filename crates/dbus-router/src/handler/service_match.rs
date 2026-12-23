///
/// Handler which decides which D-Bus remote service to use based on the
/// service being used
///

use std::collections::{HashMap, HashSet};
use crate::client::RemoteInfo;
use crate::dbus_message::DBusMessage;

use super::{Handler, HandlerFactory, RemoteType};

///
/// Factory for handlers which process messages based on a set of services, objects' paths and interfaces
///
pub struct ServiceMatchHandlerFactory {
    services: Vec<String>
}

impl ServiceMatchHandlerFactory {
    pub fn new(services: Vec<&str>) -> Self {
        ServiceMatchHandlerFactory{
            services: services.iter().map(|s| String::from(*s)).collect()
        }
    }
}

impl HandlerFactory for ServiceMatchHandlerFactory {
    fn create(&self) -> Box<dyn Handler + Send + Sync> {
        Box::new(ServiceMatchHandler {
            services: self.services.clone(),
            msg_ids: HashSet::new()
        })
    }
}

///
/// Actual simple handler
///
struct ServiceMatchHandler {
    services: Vec<String>,
    msg_ids:HashSet<u32>
}

impl Handler for ServiceMatchHandler {
    fn process_message_from_client(&mut self, _client_dbus_name: Option<&String>, _remotes: &HashMap<RemoteType, RemoteInfo>, msg:&mut DBusMessage) -> Option<RemoteType> {
        // test for service match
        if self.services.len()>0 {
            match msg.destination() {
                Some(dest) => {
                    if self.services.contains(&String::from(dest)) {
                        return Some(RemoteType::OTHER)
                    }
                    else {
                        return None
                    }
                }
                None => return None
            }
        }
        return None
    }

    fn process_message_from_remote(&mut self, _client_dbus_name: &str, _remote: RemoteType, _remotes: &HashMap<RemoteType, RemoteInfo>, msg:&mut DBusMessage) -> bool {
        if let Some(reply)=msg.reply_serial() {
            if self.msg_ids.contains(&reply) {
                self.msg_ids.remove(&reply);
                return true
            }
        }
        false
    }
}
