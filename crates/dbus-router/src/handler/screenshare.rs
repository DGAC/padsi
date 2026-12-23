///
/// Handler which allows desktop screensharing using the org.freedesktop.portal.Desktop
/// service. Refer to https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.ScreenCast.html
///

use padsi::trace::{debug, error, warn};
use std::collections::HashMap;
use crate::{client::RemoteInfo, dbus_message::{DBusMessage, MessageType}};
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

use super::{Handler, HandlerFactory, RemoteType};

pub struct ScreenshareHandlerFactory {}

impl ScreenshareHandlerFactory {
    pub fn new() -> Self {
        ScreenshareHandlerFactory{}
    }
}

impl HandlerFactory for ScreenshareHandlerFactory {
    fn create(&self) -> Box<dyn Handler + Send + Sync> {
        Box::new(ScreenshareHandler {
            ofpd_call_serial: None,
            ofpd_uname: None,
            request_object_paths: HashMap::new()
        })
    }
}

///
/// Actual simple handler
///
struct ScreenshareHandler {
    ofpd_call_serial:Option<u32>, // serial number of the GetNameOwner() for org.freedesktop.portal.Desktop
    ofpd_uname:Option<String> ,// unique D-Bus name of the org.freedesktop.portal.Desktop service

    request_object_paths: HashMap<String, String>, // key=client Request object path, value=remote Request object path and the other way around
}

/// convert a D-Bus name like ":1.345" to "1_345"
fn transform_dbus_name(name: &str) -> String {
    if name.starts_with(":") {
        let x=&name[1..]; // we already checked that bus_name starts with ':' when defining it
        x.replace(".", "_")
    } else {
        name.replace(".", "_")
    }
}

// replace the <D-Bus name> part in a Request object path like '/org/freedesktop/portal/desktop/request/<D-Bus name>/<client extra stuff>'
// by the one provided
fn transform_request_object_path(path: &str, bus_name:&str) -> String {
    path.split("/")
        .enumerate()
        .map(|(index, item)| {
            if index==6 {
                transform_dbus_name(bus_name)
            } else {
                String::from(item)
            }
        }).collect::<Vec<String>>().join("/")
}

impl ScreenshareHandler {
    fn insert_request_object_path(&mut self, p1: &str, p2: &str) {
        let p1=p1.trim_matches('\'');
        let p2=p2.trim_matches('\'');
        self.request_object_paths.insert(p1.into(), p2.into());
        self.request_object_paths.insert(p2.into(), p1.into());
        debug!(p1, p2, "NEW-REQ-OBJPATH");
    }

    fn get_request_object_path(&self, path:&str) -> Option<&String> {
        let path=path.trim_matches('\'');
        self.request_object_paths.get(path)
    }
}

impl Handler for ScreenshareHandler {
    fn process_message_from_client(&mut self, client_dbus_name: Option<&String>, remotes: &HashMap<RemoteType, RemoteInfo>, msg: &mut DBusMessage) -> Option<RemoteType> {
        if let Some(mut rule)=msg.get_add_remove_match_rule() &&
            let Some(iface)=rule.get("interface") {
            match iface.as_str() {
                "'org.freedesktop.DBus'" => {
                    if let Some(member)=rule.get("member") && member=="'NameOwnerChanged'" &&
                        let Some(path)=rule.get("path") && path=="'/org/freedesktop/DBus'" &&
                        let Some(arg0)=rule.get("arg0") && arg0=="'org.freedesktop.portal.Desktop'" {
                            return Some(RemoteType::OTHER)
                        }
                }
                "'org.freedesktop.DBus.Properties'" => {
                    if let Some(member)=rule.get("member") && member=="'PropertiesChanged'" &&
                        let Some(path)=rule.get("path") {
                        if path=="'/org/freedesktop/portal/desktop'" &&
                            let Some(arg0)=rule.get("arg0") && arg0=="'org.freedesktop.portal.ScreenCast'" {
                            return Some(RemoteType::OTHER)
                        }
                        if let Some(remote_rpath)=self.get_request_object_path(path) {
                            // change path rule
                            rule.insert("path".into(), remote_rpath.clone());
                            let rule_str=rule.iter().map(|(k,v)| format!("{k}={v}")).collect::<Vec<String>>().join(",");
                            if let Err(err)=msg.set_body_as::<String>(&rule_str) {
                                error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=%err, "could not alter message with new rule")
                            }
                            return Some(RemoteType::OTHER)
                        }
                    }
                }
                "'org.freedesktop.portal.ScreenCast'" => {
                    return Some(RemoteType::OTHER)
                }
                "'org.freedesktop.portal.Request'" => {
                    // rule contains the 'path' which is a client chosen Request object path like '/org/freedesktop/portal/desktop/request/<client unique name>/<client extra stuff>', we need to
                    // change the <client unique name> with the D-Bus name assigned by the OTHER D-Bus server
                    match rule.get("path") {
                        Some(path) => {
                            match remotes.get(&RemoteType::OTHER) {
                                // change path rule
                                Some(other) => {
                                    let rpath=transform_request_object_path(path, &other.bus_name);
                                    if let Some(member)=msg.member() && member=="AddMatch" {
                                        self.insert_request_object_path(path, &rpath);
                                    }
                                    rule.insert("path".into(), rpath);
                                    let rule_str=rule.iter().map(|(k,v)| format!("{k}={v}")).collect::<Vec<String>>().join(",");
                                    if let Err(err)=msg.set_body_as::<String>(&rule_str) {
                                        error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=%err, "could not alter message with new rule")
                                    }
                                }
                                None => error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error="OTHER remote connection not yet opened")
                            }
                        }
                        None => error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error="no 'path' key in match rule for org.freedesktop.portal.Request")
                    }
                    return Some(RemoteType::OTHER)
                }
                "'org.freedesktop.portal.Session'" => {
                    match rule.get("path") {
                        Some(data_s) => {
                            match self.get_request_object_path(data_s) {
                                Some(rpath) => {
                                    rule.insert("path".into(), rpath.clone());
                                    let rule_str=rule.iter().map(|(k,v)| format!("{k}={v}")).collect::<Vec<String>>().join(",");
                                    if let Err(err)=msg.set_body_as::<String>(&rule_str) {
                                        error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=%err, "could not alter message with new rule")
                                    }
                                }
                                None => error!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=format!("no remote Request object path for '{}'", data_s), "CODEBUG1")
                            }
                        }
                        None => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error="no 'path' part in the rule")
                    }
                    return Some(RemoteType::OTHER)
                }
                _ => {}
            }
        }
        if let Some(name)=msg.get_start_service_by_name_arg() && name=="org.freedesktop.portal.Desktop" {
            return Some(RemoteType::OTHER)
        }
        if let Some(name)=msg.get_name_owner_arg() && name=="org.freedesktop.portal.Desktop" {
            self.ofpd_call_serial=Some(msg.serial());
            return Some(RemoteType::OTHER)
        }
        if let Some(name)=msg.get_name_has_owner_arg() && name=="org.freedesktop.portal.Desktop" {
            return Some(RemoteType::OTHER)
        }
        if let Some(uname)=&self.ofpd_uname {
            if let Some(name)=msg.get_all_properties_arg(uname, Some("/org/freedesktop/portal/desktop")) &&
                name=="org.freedesktop.portal.ScreenCast" {
                return Some(RemoteType::OTHER)
            }
            if let Some(name)=msg.get_all_properties_arg(uname, None) &&
                name=="org.freedesktop.portal.Session" {
                if let Some(path)=msg.path() {
                    if let Some(rpath)=self.get_request_object_path(&path) {
                        if let Err(err)=msg.set_path(rpath) {
                            error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not set message's path to '{rpath}'");
                        }
                    }
                }
                return Some(RemoteType::OTHER)
            }

            if msg.message_type()==MessageType::MethodCall &&
                let Some(dest)=msg.destination() && &dest==uname {
                if let Some(path)=msg.path() && path=="/org/freedesktop/portal/desktop" &&
                    let Some(iface)=msg.interface() && iface=="org.freedesktop.portal.ScreenCast" &&
                    let Some(member)=msg.member() && (member=="CreateSession" || member=="SelectSources" || member=="Start" || member=="OpenPipeWireRemote") {
                        match client_dbus_name {
                            Some(_client_dbus_name) => {
                                match remotes.get(&RemoteType::OTHER) {
                                    Some(rinfo) => {
                                        match &*member {
                                            "SelectSources" | "OpenPipeWireRemote" => {
                                                // signature is "(oa{sv})"
                                                match msg.get_body_as::<(OwnedObjectPath, Vec<(String, OwnedVariant)>)>() {
                                                    Ok((data_o, data_v)) => {
                                                        let cpath=data_o.as_str();
                                                        let rpath=transform_request_object_path(cpath, &rinfo.bus_name);
                                                        self.insert_request_object_path(cpath, &rpath);

                                                        match OwnedObjectPath::try_from(rpath) {
                                                            Ok(no) => {
                                                                if let Err(err)=msg.set_body_as::<(OwnedObjectPath, Vec<(String, OwnedVariant)>)>(&(no, data_v)) {
                                                                    error!(msg=%msg, error=%err, "could not get message's body for signature '(ua{{sv}})'");
                                                                }
                                                            }
                                                            Err(err) => {
                                                                let rpath=self.get_request_object_path(cpath).unwrap();
                                                                warn!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=%err, "could not create ObjectPath from '{rpath}'")
                                                            }
                                                        }
                                                    }
                                                    Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_client", msg=%msg, error=%err, "could not get message's body for signature '(oa{{sv}})'")
                                                }
                                            }
                                            "Start" => {
                                                // signature is "(osa{sv})"
                                                match msg.get_body_as::<(OwnedObjectPath, String, Vec<(String, OwnedVariant)>)>() {
                                                    Ok((data_o, data_s, data_v)) => {
                                                        match self.get_request_object_path(data_o.as_str()) {
                                                            Some(rpath) => {
                                                                match OwnedObjectPath::try_from(rpath.as_str()) {
                                                                    Ok(no) => {
                                                                        if let Err(err)=msg.set_body_as::<(OwnedObjectPath, String, Vec<(String, OwnedVariant)>)>(&(no, data_s, data_v)) {
                                                                            error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not get message's body for signature '(ua{{sv}})'");
                                                                        }
                                                                    }
                                                                    Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not create ObjectPath from '{rpath}'")
                                                                }
                                                            }
                                                            None => error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=format!("no remote Request object path for '{}'", data_o.as_str()), "CODEBUG2")
                                                        }
                                                    }
                                                    Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not get message's body for signature '(osa{{sv}})'")
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    None => error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error="no RemoteInfo for remote 'OTHER'")
                                }
                            }
                            None => error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error="client should have a D-Bus name")
                        }
                    return Some(RemoteType::OTHER)
                }
                if let Some(path)=msg.path() && let Some(rpath)=self.get_request_object_path(&path) {
                    if let Err(err)=msg.set_path(rpath) {
                        error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not set message's path to '{rpath}'");
                    }
                    return Some(RemoteType::OTHER)
                }
            }
        }
        None
    }

    fn process_message_from_remote(&mut self, client_dbus_name: &str, _remote: RemoteType, _remotes: &HashMap<RemoteType, RemoteInfo>, msg: &mut DBusMessage) -> bool {
        match msg.message_type() {
            MessageType::MethodReturn => {
                if let Some(serial)=self.ofpd_call_serial &&
                    let Some(reply_serial)=msg.reply_serial() &&
                    serial==reply_serial {
                    match msg.get_body_as::<String>() {
                        Ok(uname) => {
                            self.ofpd_uname=Some(uname);
                            self.ofpd_call_serial=None
                        }
                        Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not get reply for GetNameOwner call")
                    }
                    return true
                }
                if msg.signature()=="o" {
                    match msg.get_body_as::<OwnedObjectPath>() {
                        Ok(oname) => {
                            if let Some(rpath)=self.get_request_object_path(oname.as_str()) {
                                match OwnedObjectPath::try_from(rpath.as_str()) {
                                    Ok(oname) => {
                                        if let Err(err)=msg.set_body_as::<OwnedObjectPath>(&oname) {
                                            error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not get message's body for signature 'o'");
                                        }
                                    }
                                    Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not create ObjectPath from '{rpath}'")
                                }
                            }
                        }
                        Err(err) => warn!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not get object path for signatire 'o'")
                    }
                }
            }
            MessageType::Signal => {
                if let Some(path)=msg.path() && path.starts_with("/org/freedesktop/portal/desktop/request/") &&
                    let Some(iface)=msg.interface() && iface=="org.freedesktop.portal.Request" &&
                    let Some(member)=msg.member() && member=="Response" {
                    // alter path
                    match self.get_request_object_path(&path) {
                        Some(cpath) => {
                            match msg.set_path(cpath) {
                                Ok(r) => if r {
                                    debug!(module="ScreenshareHandler", context="process_message_from_remote", msg_id=msg.serial(), old_path=path, new_path=cpath, "changed message's path")
                                }
                                Err(err) => {
                                    error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not set message's path to '{cpath}'");
                                    return true
                                }
                            }
                        }
                        None => error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=format!("no client Request object path for '{path}'"), "CODEBUG3")
                    }

                    // alter contents
                    let sign="(ua{sv})";
                    let (data_u32, mut data_v)=match msg.get_body_as::<(u32, Vec<(String, OwnedVariant)>)>() {
                        Ok(d) => d,
                        Err(err) => {
                            warn!(msg=%msg, error=%err, "could not get message's body for signature '{sign}'");
                            return true
                        }
                    };
                    for (key, value) in data_v.iter_mut() {
                        if key=="session_handle" {
                            match value.downcast_ref::<&str>() {
                                Ok(path) => {
                                    let cpath=transform_request_object_path(path, client_dbus_name);
                                    self.insert_request_object_path(path, &cpath);
                                    match Variant::new(ObjectPath::try_from(cpath.as_str()).unwrap()).try_into_owned() {
                                        Ok(nvalue) => {
                                            *value=nvalue
                                        }
                                        Err(err) => {
                                            error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could create OwnedValue from '{cpath}'");
                                            return true
                                        }
                                    }
                                }
                                Err(err) => {
                                    error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could get OwnedValue as str");
                                    return true
                                }
                            }
                        }
                    }

                    if let Err(err)=msg.set_body_as::<(u32, Vec<(String, OwnedVariant)>)>(&(data_u32, data_v)) {
                        error!(msg=%msg, error=%err, "could not get message's body for signature '(ua{{sv}})'");
                    }
                    return true
                }
                if let Some(path)=msg.path() &&
                    let Some(iface)=msg.interface() && iface=="org.freedesktop.portal.Session" &&
                    let Some(member)=msg.member() && member=="Closed" {
                    // alter path
                    match self.get_request_object_path(&path) {
                        Some(cpath) => {
                            match msg.set_path(&cpath) {
                                Ok(r) => if r {
                                    debug!(module="ScreenshareHandler", context="process_message_from_remote", msg_id=msg.serial(), old_path=path, new_path=cpath, "changed message's path")
                                }
                                Err(err) => {
                                    error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=%err, "could not set message's path to '{cpath}'");
                                }
                            }
                        }
                        None => error!(module="ScreenshareHandler", context="process_message_from_remote", msg=%msg, error=format!("no client Request object path for '{path}'"), "CODEBUG5")
                    }
                    return true
                }
            }
            _ => {
            }
        }
        false
    }
}
