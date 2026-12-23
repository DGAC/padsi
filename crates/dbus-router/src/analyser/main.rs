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


use anyhow::{Result, anyhow, bail};
use clap::Parser;
use dbus_router::DBusRouter;
use std::env;
use std::path::PathBuf;
use tokio::process::Command;
use tokio::signal;
use tempfile::TempDir;

use padsi::trace::{tracing_setup_json, LevelFilter, TraceConfig};

///
/// D-Bus message analyser, run a program behind a proxy and analyse its communications
/// with the D-Bus session service
///

#[derive(Parser, Debug)]
#[command(name = "dbus-analyser", about = "D-Bus analyser proxy")]
struct Args {
    #[arg(short)]
    /// Keep log file as the specified file name
    logs_file: Option<String>,
    child_args: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let tmp_dir = TempDir::new()?;

    // init logging
    let mut log_dir:PathBuf = tmp_dir.path().into();
    if let Ok(v) = env::var("LOG_DIR") {
        log_dir = PathBuf::from(&v)
    }
    println!("Logging to directory '{:?}'", log_dir);

    let trace_conf = TraceConfig::new(&log_dir.as_os_str().to_str().unwrap(), "dbus-analyser")
        .with_stdout_output(false)
        .with_file_level(LevelFilter::TRACE)
        .with_syslog_level(LevelFilter::OFF);
    let _t = tracing_setup_json(&trace_conf).expect("Failed to initialize logging");

    // create D-Bus router
    let bus_addr=env::var("DBUS_SESSION_BUS_ADDRESS")?;
    let mut parts=bus_addr.splitn(2, ":");
    let transport=parts.next().ok_or(anyhow!("unhandled DBUS_SESSION_BUS_ADDRESS environment variable format"))?;
    if transport!="unix" {
        bail!("unhandled transport '{transport}' in DBUS_SESSION_BUS_ADDRESS environment variable")
    }
    let keyvalues=parts.next().ok_or(anyhow!("unhandled DBUS_SESSION_BUS_ADDRESS environment variable format"))?.split(",");
    let mut session_dbus_path:Option<&str>=None;
    for keyval in keyvalues {
        let mut parts=keyval.splitn(2, "=");
        if let Some(key)=parts.next() && key=="path" {
            session_dbus_path=Some(parts.next().ok_or(anyhow!("invalid part '{keyval}' in DBUS_SESSION_BUS_ADDRESS environment variable"))?);
            break;
        }
    };
    if let None=session_dbus_path {
        bail!("could not identify the session D-Bus socket path")
    }

    let router_dbus_socket=log_dir.join("dbus-router.socket");
    println!("D-Bus router socket: {}", router_dbus_socket.to_string_lossy());

    let router = DBusRouter::new(
        &router_dbus_socket,
        PathBuf::from(session_dbus_path.unwrap()),
        Option::<PathBuf>::None
    );

    // start process being tested
    let args = Args::parse();
    if args.child_args.len()<1 {
        bail!("You must specify a program to run")
    }

    let prog=args.child_args.get(0).unwrap();
    match Command::new(&prog)
        .args(&args.child_args[1..])
        .env("DBUS_SESSION_BUS_ADDRESS", &format!("unix:path={}", router_dbus_socket.to_string_lossy()))
        .kill_on_drop(true) // important: kill the process if we drop the handle
        .spawn() {
        Ok(mut child) => {
            println!("Enter CTRL-C to cancel or stop the started process and generate the report");
            let router_t=router.run();
            let ctrlc_t=signal::ctrl_c();
            tokio::select! {
                result = router_t => {
                    println!("Router finished completed first: {result:?}");
                    // child is still running, kill and reap it
                    child.kill().await?;
                }
                status = child.wait() => {
                    println!("Subprocess exited first: {}", status?);
                }
                _ = ctrlc_t => {
                    println!("Cancelled");
                    // child is still running, kill and reap it
                    child.kill().await?;
                }
            }

            // identify log file
            let json_files:Vec<PathBuf>=std::fs::read_dir(&log_dir)?.into_iter().filter_map(|re| match re {
                Ok(e) => {
                    let p=e.path();
                    if let Some(ext)=p.extension() && ext=="json" {
                        Some(p)
                    }
                    else {
                        None
                    }
                }
                Err(_) => None
            }).collect();
            if json_files.len()==0 {
                bail!("could not find generated JSON log file")
            }
            if json_files.len()>1 {
                bail!("not handling the case when more than 1 JSON file is generated")
            }
            let log_file=&json_files[0];

            // keep ligs file if asked
            if let Some(lfile)=args.logs_file {
                std::fs::copy(log_file, lfile)?;
            }

            // Report generation
            println!("Generating report...");
            let exe_path=env::current_exe()?;
            let exe_dir=exe_path.parent().ok_or(anyhow!("could not get this exe's directory"))?;
            let renderer_path=PathBuf::from(exe_dir).join("renderer.py");
            println!("renderer path: {renderer_path:?}");
            let mut child=Command::new(&renderer_path)
                .args([
                    &std::ffi::OsString::from("report"),
                    log_file.as_os_str(),
                    &std::ffi::OsString::from("--debug"),
                    &std::ffi::OsString::from("--prefix"),
                    &std::ffi::OsString::from(format!("report-{prog}")),
                    &std::ffi::OsString::from("--format"),
                    &std::ffi::OsString::from("pdf"),
                ])
                .spawn().expect("could not run the 'renderer.py' program");
            if let Err(err)=child.wait().await {
                bail!("Failed to generate report: {err}")
            }
            Ok(())
        }
        Err(err) => {
            bail!("Failed to run program {prog}: {err}")
        }
    }
}
