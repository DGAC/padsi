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
use clap::Parser;
use dbus_router::{DBusRouter, handler::{NotificationHandlerFactory, ScreensaverHandlerFactory, ScreenshareHandlerFactory}};
use std::env;

use padsi::trace::{tracing_setup_json, LevelFilter, TraceConfig};

/// D-Bus message router for PADSI zones.
#[derive(Parser, Debug)]
#[command(name = "dbus-router", about = "D-Bus proxy router for PADSI zones")]
struct Args {
    /// Path to the host's D-Bus socket (e.g. /run/user/$UID/bus)
    host_dbus_socket: String,

    /// Path to the DBus socket of the zone's private DBus service
    private_dbus_socket: String,

    /// Path of the Unix socket to be created by this program
    router_dbus_socket: String,

    /// Allow screen share
    #[arg(long)]
    screenshare: bool,

    /// Allow desktop notification
    #[arg(long)]
    notifications: bool,

    /// Allow screensaver access
    #[arg(long)]
    screensaver: bool,
}

#[tokio::main]
//#[tokio::main(flavor = "multi_thread", worker_threads = 1)]
async fn main() -> Result<()> {
    // init logging
    let mut log_dir = String::from("/var/log");
    if let Ok(v) = env::var("LOG_DIR") {
        log_dir = String::from(v)
    }
    let trace_level=match env::var("TRACING") {
        Ok(_) => LevelFilter::TRACE,
        Err(_) => LevelFilter::OFF
    };
    println!("Logging to directory '{}'", log_dir);
    let trace_conf = TraceConfig::new(&log_dir, "dbus-router")
        .with_stdout_output(false)
        .with_file_level(trace_level)
        .with_syslog_level(LevelFilter::INFO);
    let _t = tracing_setup_json(&trace_conf).expect("Failed to initialize logging");

    let args = Args::parse();

    let mut router = DBusRouter::new(
        args.router_dbus_socket.clone(),
        args.private_dbus_socket.clone(),
        Some(args.host_dbus_socket.clone())
    );

    if args.notifications {
        router.add_factory_handler(NotificationHandlerFactory::new())
    }

    if args.screensaver {
        router.add_factory_handler(ScreensaverHandlerFactory::new())
    }

    if args.screenshare {
        router.add_factory_handler(ScreenshareHandlerFactory::new())
        // router.add_handler(Selector::new(
        //     "host-dbus",
        //     PathBuf::from(&args.host_dbus_socket),
        //     Some("org.freedesktop.portal.Desktop".into()),
        //     Some("/org/freedesktop/portal/desktop/".into()),
        //     vec![
        //         "org.freedesktop.portal.ScreenCast".into(),
        //         "org.freedesktop.portal.Camera".into(),
        //     ],
        // ))
    }

    router.run().await
}
