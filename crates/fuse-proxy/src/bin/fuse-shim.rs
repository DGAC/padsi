//
// Copyright (c) 2025-2026 DGAC/DSNA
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

//
// This program acts as the "fusermount" / "fusermount3" binary and relies on the fuse-proxy to
// perform the actual operations
//

use fuse_proxy::{Request, Response};
use nix::fcntl::{FcntlArg, fcntl};
use padsi::trace::debug;
use std::env;
use std::fs;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, BorrowedFd};
use std::path::PathBuf;
use std::process::exit;
use std::sync::Arc;
use tokio::net::UnixStream;

use padsi::trace::{LevelFilter, TraceConfig, error, tracing_setup_json};
use padsi::unix_socket::SocketBuffer;

const PROXY_SOCKET_PATH: &str = "/bubble/run/padsi-fuse.sock";
const FD_VAR_NAME: &str = "_FUSE_COMMFD";

#[tokio::main]
async fn main() {
    // get exe name
    let exe_name = env::current_exe().expect("could not get current EXE path");
    let exe_name = exe_name
        .file_name()
        .expect("could not get current EXE file name")
        .to_string_lossy();

    // init logging
    let log_dir = PathBuf::from("/var/log");
    let trace_conf = TraceConfig::new(log_dir.as_os_str().to_str().unwrap(), &exe_name)
        .with_stdout_output(false)
        .with_file_level(LevelFilter::ERROR)
        .with_syslog_level(LevelFilter::ERROR);
    let _t = tracing_setup_json(&trace_conf).expect("Failed to initialize logging");

    match exe_name.as_ref() {
        "fusermount" | "fusermount3" => main_fusermount().await,
        "umount" => main_umount().await,
        _ => {
            error!("unexpected program name '{exe_name}'");
            exit(1)
        }
    }
}

///
/// Main function when program being shimed is fusermount/fusermount3
///
async fn main_fusermount() {
    // parse arguments
    let args: Vec<String> = env::args().skip(1).collect();
    debug!("args={args:?}");
    let socket_path = env::var("FUSE_PROXY_SOCK").unwrap_or_else(|_| PROXY_SOCKET_PATH.to_string());

    let mut unmount = false;
    let mut lazy = false;
    let mut quiet: bool = false;
    let mut options_raw = String::new();
    let mut mountpoint = String::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-u" => unmount = true,
            "-z" => lazy = true,
            "-uz" | "-zu" => {
                unmount = true;
                lazy = true;
            }
            "-o" => {
                i += 1;
                if i < args.len() {
                    options_raw = args[i].clone();
                }
            }
            "-q" => quiet = true,
            arg if arg.starts_with("-o") => {
                options_raw = arg[2..].to_string();
            }
            "--" => {
                if i + 1 < args.len() {
                    mountpoint = args[i + 1].clone();
                }
                break;
            }
            arg if !arg.starts_with('-') => {
                mountpoint = arg.to_string();
            }
            _ => {}
        }
        i += 1;
    }

    if mountpoint.is_empty() {
        let errmsg = "no mountpoint specified";
        error!(errmsg);
        eprintln!("{errmsg}");
        exit(1);
    }

    // Resolve relative paths (libfuse3 sometimes chdirs to parent and passes ".")
    let resolved_mountpoint = fs::canonicalize(&mountpoint)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(mountpoint);

    // prepare and send request
    let req = match unmount {
        // unmount operation
        true => {
            Request::FuserUnmount {
                mountpoint: resolved_mountpoint,
                lazy,
            }
        }

        // mount operation
        false => {
            let fuse_fd = match std::env::var(FD_VAR_NAME) {
                Ok(s) => match s.parse::<i32>() {
                    Ok(fd) => match adopt_fd(fd) {
                        Ok(fd) => fd,
                        Err(_) => {
                            let errmsg = format!(
                                "'{FD_VAR_NAME}' environment variable is not an opened file descriptor"
                            );
                            error!(errmsg);
                            eprintln!("{errmsg}");
                            exit(1);
                        }
                    },
                    Err(_) => {
                        let errmsg = format!("Invalid '{FD_VAR_NAME}' environment variable value");
                        error!(errmsg);
                        eprintln!("{errmsg}");
                        exit(1);
                    }
                },
                Err(_) => {
                    let errmsg = format!("No '{FD_VAR_NAME}' environment variable specified");
                    error!(errmsg);
                    eprintln!("{errmsg}");
                    exit(1);
                }
            };

            Request::FuserMount {
                options: options_raw,
                mountpoint: resolved_mountpoint,
                quiet,
                fd: Some(Arc::new(fuse_fd)),
            }
        }
    };

    // connect to fuse-proxy
    let stream = UnixStream::connect(&socket_path).await.unwrap_or_else(|e| {
        let errmsg = format!("failed to connect to {socket_path}: {e}");
        error!(errmsg);
        eprintln!("{errmsg}");
        exit(1);
    });
    let mut sb = SocketBuffer::new(stream, "to-proxy");
    sb.run();

    if let Err(err) = sb.write(req).await {
        let errmsg = format!("Error: {err}");
        error!(errmsg);
        eprintln!("{errmsg}");
        exit(1)
    }

    // Read response
    match sb.read::<Response>().await {
        Ok(resp) => {
            if !resp.stderr.is_empty() {
                eprintln!("{}", resp.stderr)
            }
            if !resp.stdout.is_empty() {
                println!("{}", resp.stdout)
            }
            exit(resp.status)
        }
        Err(err) => {
            eprintln!("Error: {err}");
            exit(2)
        }
    }
}

///
/// Main function when program being shimed is umount
///
async fn main_umount() {
    // parse arguments
    let mut args: Vec<String> = env::args().skip(1).collect();
    debug!("args={args:?}");
    let socket_path = env::var("FUSE_PROXY_SOCK").unwrap_or_else(|_| PROXY_SOCKET_PATH.to_string());

    let mountpoint = match args.pop() {
        Some(mp) => {
            let mut mpp = PathBuf::from(mp);
            mpp = match mpp.canonicalize() {
                Ok(v) => v,
                Err(err) => {
                    let errmsg = format!("could not locate unmount point path: {err}");
                    error!(errmsg);
                    eprintln!("{errmsg}");
                    exit(1);
                }
            };
            match mpp.into_string() {
                Ok(v) => v,
                Err(err) => {
                    let errmsg = format!("could not represent point path as string: {err:?}");
                    error!(errmsg);
                    eprintln!("{errmsg}");
                    exit(1);
                }
            }
        }
        None => {
            let errmsg = "no mountpoint specified";
            error!(errmsg);
            eprintln!("{errmsg}");
            exit(1)
        }
    };

    // prepare and send request
    let req = Request::Umount { mountpoint, args };

    // connect to fuse-proxy
    let stream = UnixStream::connect(&socket_path).await.unwrap_or_else(|e| {
        let errmsg = format!("failed to connect to {socket_path}: {e}");
        error!(errmsg);
        eprintln!("{errmsg}");
        exit(1);
    });
    let mut sb = SocketBuffer::new(stream, "to-proxy");
    sb.run();

    if let Err(err) = sb.write(req).await {
        let errmsg = format!("Error: {err}");
        error!(errmsg);
        eprintln!("{errmsg}");
        exit(1)
    }

    // Read response
    match sb.read::<Response>().await {
        Ok(resp) => {
            if !resp.stderr.is_empty() {
                eprintln!("{}", resp.stderr)
            }
            if !resp.stdout.is_empty() {
                println!("{}", resp.stdout)
            }
            exit(resp.status)
        }
        Err(err) => {
            eprintln!("Error: {err}");
            exit(2)
        }
    }
}

pub fn adopt_fd(raw_fd: i32) -> io::Result<OwnedFd> {
    if raw_fd < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file descriptor cannot be negative",
        ));
    }

    let borrowed_fd = unsafe { BorrowedFd::borrow_raw(raw_fd) };

    // Check if the FD is valid and currently open in this process.
    if fcntl(borrowed_fd, FcntlArg::F_GETFD).is_err() {
        return Err(io::Error::last_os_error());
    }

    Ok(unsafe { OwnedFd::from_raw_fd(raw_fd) })
}
