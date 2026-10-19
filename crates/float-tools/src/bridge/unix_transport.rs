//! Unix-domain-socket transport for the resident bridge.
//!
//! The peer must run as the same user (checked with the kernel's peer credentials), and every
//! request still has to present the per-launch bearer token from the discovery file.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use uuid::Uuid;

use super::{BridgeContext, BridgeError, BridgeReply, MAX_BRIDGE_CLIENTS, MAX_BRIDGE_LINE_BYTES};
use crate::{ToolError, ToolErrorCode};

/// Byte stream used by [`super::BridgeClient`] to talk to the bridge.
pub(super) type Stream = UnixStream;

/// Listener thread and socket file owned for the lifetime of the bridge.
pub(super) struct Server {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    socket_path: PathBuf,
}

/// Binds a fresh socket and starts accepting clients. Returns the endpoint to advertise.
pub(super) fn serve(context: BridgeContext) -> Result<(Server, PathBuf), BridgeError> {
    let socket_path = std::env::temp_dir().join(format!("float-daw-{}.sock", Uuid::new_v4()));
    let listener = UnixListener::bind(&socket_path).map_err(|source| BridgeError::Io {
        operation: "bind Unix bridge socket",
        path: socket_path.clone(),
        source,
    })?;
    if let Err(source) = listener.set_nonblocking(true) {
        let _ = std::fs::remove_file(&socket_path);
        return Err(BridgeError::Io {
            operation: "configure Unix bridge socket",
            path: socket_path,
            source,
        });
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("float-mcp-bridge".to_owned())
        .spawn(move || accept_loop(listener, stop_thread, context))
        .map_err(|source| {
            let _ = std::fs::remove_file(&socket_path);
            BridgeError::Io {
                operation: "spawn bridge server",
                path: socket_path.clone(),
                source,
            }
        })?;
    Ok((
        Server {
            stop,
            thread: Some(thread),
            socket_path: socket_path.clone(),
        },
        socket_path,
    ))
}

/// Opens a connection to the advertised endpoint.
pub(super) fn connect(endpoint: &Path) -> std::io::Result<Stream> {
    UnixStream::connect(endpoint)
}

/// Reports whether a bridge is accepting connections at the advertised endpoint.
pub(super) fn endpoint_is_live(endpoint: &Path) -> bool {
    endpoint.exists() && connect(endpoint).is_ok()
}

fn accept_loop(listener: UnixListener, stop: Arc<AtomicBool>, context: BridgeContext) {
    let active_clients = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                // BSD-derived kernels (macOS) hand out accepted sockets that inherit the
                // listener's O_NONBLOCK; a request spanning several reads would then fail with
                // WouldBlock instead of waiting for the rest of its line.
                if stream.set_nonblocking(false).is_err()
                    || stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .is_err()
                {
                    continue;
                }
                if active_clients.fetch_add(1, Ordering::AcqRel) >= MAX_BRIDGE_CLIENTS {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let context = context.clone();
                let clients = Arc::clone(&active_clients);
                let spawn = std::thread::Builder::new()
                    .name("float-mcp-bridge-client".to_owned())
                    .spawn(move || {
                        handle_stream(stream, &context);
                        clients.fetch_sub(1, Ordering::AcqRel);
                    });
                if spawn.is_err() {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                continue;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn handle_stream(mut stream: UnixStream, context: &BridgeContext) {
    if !peer_is_same_user(&stream) {
        let reply = BridgeReply::error(ToolError::new(
            ToolErrorCode::PermissionDenied,
            "The local bridge peer user was rejected.",
        ));
        if serde_json::to_writer(&mut stream, &reply).is_ok() {
            let _ = stream.write_all(b"\n");
        }
        return;
    }

    let mut line = String::new();
    let read = stream
        .try_clone()
        .map(BufReader::new)
        .and_then(|mut reader| {
            (&mut reader)
                .take((MAX_BRIDGE_LINE_BYTES + 1) as u64)
                .read_line(&mut line)
        });
    let Some(reply) = context.reply_for_line(read, &line) else {
        return;
    };
    if serde_json::to_writer(&mut stream, &reply).is_ok() {
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
fn peer_is_same_user(stream: &UnixStream) -> bool {
    nix::unistd::getpeereid(stream)
        .map(|(uid, _)| uid == nix::unistd::geteuid())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn peer_is_same_user(stream: &UnixStream) -> bool {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

    getsockopt(stream, PeerCredentials)
        .map(|credentials| credentials.uid() == nix::unistd::geteuid().as_raw())
        .unwrap_or(false)
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "linux"
)))]
fn peer_is_same_user(_stream: &UnixStream) -> bool {
    false
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake a blocked accept so the loop observes the stop flag promptly.
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}
