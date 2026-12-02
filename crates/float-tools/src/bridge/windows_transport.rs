//! Named-pipe transport for the resident bridge on Windows.
//!
//! The server owns a dedicated thread running a small single-threaded Tokio runtime, because
//! `tokio::net::windows::named_pipe` is the safe way to serve overlapped pipes (this crate
//! forbids `unsafe`). The protocol is the same newline-delimited JSON exchange as on Unix.
//!
//! Access control:
//! - The pipe name is random and the first instance is created with
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE`, so another process cannot pre-create the name.
//! - Remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`).
//! - The default pipe DACL grants write access only to the creating user, SYSTEM and
//!   Administrators. Other users can open it read-only at most, and the server never writes
//!   before it has received a valid request, so they cannot obtain a reply.
//! - Every request still has to present the per-launch bearer token from the discovery file.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use uuid::Uuid;

use super::{BridgeContext, BridgeError, MAX_BRIDGE_CLIENTS, MAX_BRIDGE_LINE_BYTES};

/// Byte stream used by [`super::BridgeClient`] to talk to the bridge.
pub(super) type Stream = File;

/// `ERROR_PIPE_BUSY`: every instance of the pipe is currently serving a client.
const ERROR_PIPE_BUSY: i32 = 231;
/// How long a client keeps retrying while every pipe instance is busy.
const CONNECT_RETRY_WINDOW: Duration = Duration::from_secs(2);
/// How long the server waits for a request line, and for the reply to be written.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the server waits for the client to read the reply and close its end.
const CLIENT_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `serve` waits for the listener thread to create the first pipe instance.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Listener thread owned for the lifetime of the bridge.
pub(super) struct Server {
    shutdown: tokio::sync::watch::Sender<bool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Creates the pipe and starts accepting clients. Returns the endpoint to advertise.
pub(super) fn serve(context: BridgeContext) -> Result<(Server, PathBuf), BridgeError> {
    let pipe_name = PathBuf::from(format!(r"\\.\pipe\float-daw-{}", Uuid::new_v4()));
    let (ready_sender, ready_receiver) = std::sync::mpsc::channel::<std::io::Result<()>>();
    let (shutdown, shutdown_receiver) = tokio::sync::watch::channel(false);
    let thread_pipe_name = pipe_name.clone();
    let thread = std::thread::Builder::new()
        .name("float-mcp-bridge".to_owned())
        .spawn(move || run(thread_pipe_name, context, shutdown_receiver, ready_sender))
        .map_err(|source| BridgeError::Io {
            operation: "spawn bridge server",
            path: pipe_name.clone(),
            source,
        })?;
    match ready_receiver.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(())) => Ok((
            Server {
                shutdown,
                thread: Some(thread),
            },
            pipe_name,
        )),
        Ok(Err(source)) => {
            let _ = thread.join();
            Err(BridgeError::Io {
                operation: "create Windows bridge pipe",
                path: pipe_name,
                source,
            })
        }
        Err(_) => {
            // The thread is detached on purpose; it exits as soon as it observes the signal.
            let _ = shutdown.send(true);
            Err(BridgeError::Protocol(
                "the bridge server did not start in time".to_owned(),
            ))
        }
    }
}

/// Opens a connection to the advertised endpoint, waiting briefly while it is busy.
pub(super) fn connect(endpoint: &Path) -> std::io::Result<Stream> {
    let deadline = Instant::now() + CONNECT_RETRY_WINDOW;
    loop {
        match OpenOptions::new().read(true).write(true).open(endpoint) {
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// Reports whether a bridge is serving the advertised endpoint.
pub(super) fn endpoint_is_live(endpoint: &Path) -> bool {
    match connect(endpoint) {
        // The probe connection is closed without a request; the server treats that as a probe.
        Ok(_) => true,
        // Busy means the pipe exists and every instance is serving someone else.
        Err(error) => error.raw_os_error() == Some(ERROR_PIPE_BUSY),
    }
}

fn run(
    pipe_name: PathBuf,
    context: BridgeContext,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    ready: std::sync::mpsc::Sender<std::io::Result<()>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    runtime.block_on(async move {
        let mut server = match ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&pipe_name)
        {
            Ok(server) => {
                let _ = ready.send(Ok(()));
                server
            }
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let active_clients = Arc::new(AtomicUsize::new(0));
        let mut clients = tokio::task::JoinSet::new();
        'accept: loop {
            while clients.try_join_next().is_some() {}
            let connected = tokio::select! {
                // A change or a dropped sender both mean the bridge is shutting down.
                _ = shutdown.changed() => break 'accept,
                result = server.connect() => result,
            };
            // Listen again before serving, so a following client never sees a missing pipe.
            let next = loop {
                match ServerOptions::new()
                    .reject_remote_clients(true)
                    .create(&pipe_name)
                {
                    Ok(next) => break next,
                    Err(_) => {
                        tokio::select! {
                            _ = shutdown.changed() => break 'accept,
                            () = tokio::time::sleep(Duration::from_millis(20)) => {}
                        }
                    }
                }
            };
            let client = std::mem::replace(&mut server, next);
            if connected.is_err() {
                continue;
            }
            if active_clients.fetch_add(1, Ordering::AcqRel) >= MAX_BRIDGE_CLIENTS {
                active_clients.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let guard = ActiveClient(Arc::clone(&active_clients));
            let context = context.clone();
            clients.spawn(async move {
                handle_client(client, context).await;
                drop(guard);
            });
        }
        drop(server);
        clients.abort_all();
        while clients.join_next().await.is_some() {}
    });
    // Do not wait for a request that is blocked on the engine service during shutdown.
    runtime.shutdown_background();
}

struct ActiveClient(Arc<AtomicUsize>);

impl Drop for ActiveClient {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn handle_client(mut pipe: NamedPipeServer, context: BridgeContext) {
    let mut line = String::new();
    let read = {
        let limited = (&mut pipe).take((MAX_BRIDGE_LINE_BYTES + 1) as u64);
        let mut reader = BufReader::new(limited);
        match tokio::time::timeout(REQUEST_TIMEOUT, reader.read_line(&mut line)).await {
            Ok(result) => result,
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "bridge request timed out",
            )),
        }
    };
    // Tool calls block on the engine service thread, so keep them off the I/O thread.
    let reply = tokio::task::spawn_blocking(move || context.reply_for_line(read, &line))
        .await
        .ok()
        .flatten();
    let Some(reply) = reply else {
        return;
    };
    let Ok(mut bytes) = serde_json::to_vec(&reply) else {
        return;
    };
    bytes.push(b'\n');
    match tokio::time::timeout(REQUEST_TIMEOUT, pipe.write_all(&bytes)).await {
        Ok(Ok(())) => {}
        _ => return,
    }
    // Dropping the server end discards data the client has not read yet, so wait until the
    // client has consumed the reply and closed its end.
    let _ = tokio::time::timeout(CLIENT_CLOSE_TIMEOUT, async {
        let mut sink = [0_u8; 64];
        loop {
            match pipe.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
