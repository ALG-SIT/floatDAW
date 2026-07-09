//! Process-isolated ML worker skeleton.

use std::io::{self, ErrorKind};
use std::time::Duration;

use float_ml::{WorkerRequest, WorkerResponse, read_frame, static_capabilities, write_frame};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_stdio_worker(env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

fn run_stdio_worker(worker_version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let capabilities = static_capabilities(worker_version);

    loop {
        let request = match read_frame::<WorkerRequest, _>(&mut reader) {
            Ok(request) => request,
            Err(float_ml::MlError::Io(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(float_ml::MlError::Io(error)) if error.kind() == ErrorKind::Interrupted => {
                continue;
            }
            Err(error) => {
                write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: None,
                        message: error.to_string(),
                    },
                )?;
                continue;
            }
        };

        match request {
            WorkerRequest::Handshake { protocol_version } => {
                if protocol_version == float_ml::IPC_PROTOCOL_VERSION {
                    write_frame(
                        &mut writer,
                        &WorkerResponse::Handshake {
                            capabilities: capabilities.clone(),
                        },
                    )?;
                } else {
                    write_frame(
                        &mut writer,
                        &WorkerResponse::Error {
                            id: None,
                            message: format!("unsupported protocol version {protocol_version}"),
                        },
                    )?;
                }
            }
            WorkerRequest::NoOp { id } => {
                write_frame(&mut writer, &WorkerResponse::NoOpAck { id })?;
            }
            WorkerRequest::Echo { id, payload } => {
                write_frame(&mut writer, &WorkerResponse::Echo { id, payload })?;
            }
            WorkerRequest::Shutdown { id } => {
                write_frame(&mut writer, &WorkerResponse::ShutdownAck { id })?;
                break;
            }
            WorkerRequest::DebugCrash { .. } => {
                std::process::exit(86);
            }
            WorkerRequest::DebugSleep { id, millis } => {
                std::thread::sleep(Duration::from_millis(millis));
                write_frame(&mut writer, &WorkerResponse::NoOpAck { id })?;
            }
        }
    }

    Ok(())
}
