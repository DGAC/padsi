use anyhow::Result;
use fuse_proxy::{Request, Response};
use std::borrow::Cow;
use std::collections::HashMap;
use std::env;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::process::Command;

use padsi::trace::{LevelFilter, TraceConfig, error, info, tracing_setup_json};
use padsi::unix_socket::SocketBuffer;

const FD_VAR_NAME: &str = "_FUSE_COMMFD";

#[tokio::main]
async fn main() -> Result<()> {
    // init logging
    let mut log_dir: PathBuf = env::current_dir()
        .expect("could not get current working directory");
    if let Ok(v) = env::var("LOG_DIR") {
        log_dir = PathBuf::from(&v)
    }

    let trace_conf = TraceConfig::new(log_dir.as_os_str().to_str().unwrap(), "fuse-proxy")
        .with_stdout_output(true)
        .with_stdout_level(LevelFilter::TRACE)
        .with_file_level(LevelFilter::DEBUG)
        .with_syslog_level(LevelFilter::DEBUG);
    let _t = tracing_setup_json(&trace_conf).expect("Failed to initialize logging");

    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!(
            "Usage: {} <socket_path> <sandbox_prefix> <host_prefix>",
            args[0]
        );
        std::process::exit(1);
    }

    let socket_path = PathBuf::from(&args[1]);

    // load paths mappings
    let mut paths_map: HashMap<String, String> = HashMap::new(); // bubble path -> corresponding host path
    let mut index = 2;
    while index < args.len() {
        paths_map.insert(args[index].clone(), args[index + 1].clone());
        info!(
            bubble_path = args[index],
            host_path = args[index + 1],
            "path mapping"
        );
        index += 2
    }
    let a_paths_map = Arc::new(paths_map);

    // remove stale socket if it exists
    if socket_path.exists() {
        std::fs::remove_file(&socket_path).expect("could not remove stale unix socket file")
    }

    // create listening socket
    let listener = std::os::unix::net::UnixListener::bind(&socket_path)
        .unwrap_or_else(|_| panic!("could not listen on socket file {:?}", socket_path));
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    info!("Listening for incoming connections");

    // listen for clients
    loop {
        match listener.accept().await {
            Ok((stream, _sockaddr)) => {
                let mut sb = SocketBuffer::new(stream, "from-shim");
                sb.run();
                let apm = a_paths_map.clone();
                tokio::spawn(async move { handle_client(sb, apm).await });
            }
            Err(err) => error!("connection accept failed: {err}"),
        }
    }
}

async fn handle_client(mut sb: SocketBuffer, paths_map: Arc<HashMap<String, String>>) {
    // read request from client
    let req = match sb.read::<Request>().await {
        Ok(msg) => msg,
        Err(err) => {
            error!("could not read message from client: {err}");
            return;
        }
    };

    // handle request
    match req {
        Request::FuserMount {
            options,
            mountpoint,
            quiet,
            fd,
        } => handle_fusermount_mount_request(&sb, paths_map, options, mountpoint, quiet, fd).await,
        Request::FuserUnmount { mountpoint, lazy } => {
            handle_fusermount_umount_request(&sb, paths_map, mountpoint, lazy).await
        }
        Request::Umount { mountpoint, args } => {
            handle_umount_prog_request(&sb, paths_map, mountpoint, args).await
        }
    }
}

async fn handle_fusermount_mount_request(
    sb: &SocketBuffer,
    paths_map: Arc<HashMap<String, String>>,
    options: String,
    mountpoint: String,
    quiet: bool,
    fd: Option<Arc<OwnedFd>>,
) {
    let Some(owned_fd) = fd else {
        let resp = Response {
            status: 1,
            stderr: Cow::Borrowed("Missing /dev/fuse FD"),
            stdout: Cow::Borrowed(""),
        };
        send_response(sb, resp).await;
        return;
    };

    let host_target = match bubble_path_to_host_path(&mountpoint, &paths_map) {
        Some(p) => p,
        None => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Invalid path '{mountpoint:?}'")),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
            return;
        }
    };
    let raw_fd = owned_fd.as_raw_fd();

    // Clear FD_CLOEXEC so the real fusermount3 inherits the FUSE fd
    clear_cloexec(&owned_fd);

    let full_opts = if options.is_empty() {
        format!("fd={}", raw_fd)
    } else {
        format!("{},fd={}", options, raw_fd)
    };

    let mut cmde = Command::new("/usr/bin/fusermount3");
    cmde.args(["-o", &full_opts, "--", &host_target]);
    if quiet {
        cmde.arg("-q");
    }
    cmde.env(FD_VAR_NAME, format!("{raw_fd}"));
    let output = cmde.output().await;

    // Keep File/OwnedFd alive until fusermount3 finishes
    drop(owned_fd);

    match output {
        Ok(out) => {
            let resp = Response {
                status: out.status.into_raw(),
                stderr: String::from_utf8_lossy(&out.stderr),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
        Err(e) => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Failed to execute /usr/bin/fusermount3: {}", e)),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
    }
}

async fn handle_fusermount_umount_request(
    sb: &SocketBuffer,
    paths_map: Arc<HashMap<String, String>>,
    mountpoint: String,
    lazy: bool,
) {
    let host_target = match bubble_path_to_host_path(&mountpoint, &paths_map) {
        Some(p) => p,
        None => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Invalid path '{mountpoint:?}'")),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
            return;
        }
    };
    let flag = if lazy { "-uz" } else { "-u" };

    match Command::new("/usr/bin/fusermount3")
        .args([flag, "--", &host_target])
        .output()
        .await
    {
        Ok(out) => {
            let resp = Response {
                status: out.status.into_raw(),
                stderr: String::from_utf8_lossy(&out.stderr),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
        Err(e) => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Failed to execute /usr/bin/fusermount3: {}", e)),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
    }
}

async fn handle_umount_prog_request(
    sb: &SocketBuffer,
    paths_map: Arc<HashMap<String, String>>,
    mountpoint: String,
    umount_args: Vec<String>,
) {
    let host_mountpoint = match bubble_path_to_host_path(&mountpoint, &paths_map) {
        Some(p) => p,
        None => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Invalid path '{mountpoint:?}'")),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
            return;
        }
    };
    match Command::new("/usr/bin/umount")
        .args(umount_args)
        .arg(host_mountpoint)
        .output()
        .await
    {
        Ok(out) => {
            let resp = Response {
                status: out.status.into_raw(),
                stderr: String::from_utf8_lossy(&out.stderr),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
        Err(e) => {
            let resp = Response {
                status: 1,
                stderr: Cow::from(format!("Failed to execute /usr/bin/umount: {}", e)),
                stdout: Cow::Borrowed(""),
            };
            send_response(sb, resp).await;
        }
    }
}

fn bubble_path_to_host_path(
    path: &str,
    paths_map: &Arc<HashMap<String, String>>,
) -> Option<String> {
    for (bubble_path, host_path) in paths_map.iter() {
        if let Some(rest) = path.strip_prefix(bubble_path) {
            return Some(format!("{}{}", host_path, rest));
        }
    }
    None
}

fn clear_cloexec(fd: &Arc<OwnedFd>) {
    use nix::fcntl::{FcntlArg, FdFlag, fcntl};
    if let Ok(flags) = fcntl(fd, FcntlArg::F_GETFD) {
        let mut fd_flags = FdFlag::from_bits_truncate(flags);
        fd_flags.remove(FdFlag::FD_CLOEXEC);
        let _ = fcntl(fd, FcntlArg::F_SETFD(fd_flags));
    }
}

async fn send_response(sb: &SocketBuffer, resp: Response<'_>) {
    info!(
        status = resp.status,
        stdout = resp.stdout.as_ref(),
        stderr = resp.stderr.as_ref(),
        "response"
    );
    if let Err(err) = sb.write(resp).await {
        error!("failed to send response: {err}")
    }
}
