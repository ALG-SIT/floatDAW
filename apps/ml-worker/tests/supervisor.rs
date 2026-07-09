//! ML worker process lifecycle and IPC regression tests.

use std::path::Path;
use std::time::Duration;

use float_ml::{MlError, MlWorkerSupervisor, SupervisorConfig, WorkerHealth};

fn worker_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ml-worker"))
}

fn config() -> SupervisorConfig {
    let mut config = SupervisorConfig::new(worker_binary());
    config.request_timeout = Duration::from_millis(300);
    config.shutdown_timeout = Duration::from_millis(500);
    config.restart_policy.max_starts = 2;
    config.restart_policy.backoff = Duration::from_millis(10);
    config
}

#[test]
fn supervisor_lazily_starts_worker_on_first_request() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    assert!(!supervisor.is_spawned());
    let capabilities = supervisor.get_capabilities().unwrap();
    assert!(supervisor.is_spawned());
    assert_eq!(
        capabilities.protocol_version,
        float_ml::IPC_PROTOCOL_VERSION
    );
    assert!(supervisor.last_capabilities().is_some());
    assert_eq!(supervisor.health(), WorkerHealth::Available);
}

#[test]
fn handshake_and_echo_round_trip_over_ipc() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let capabilities = supervisor.get_capabilities().unwrap();
    assert!(
        capabilities
            .execution_providers
            .iter()
            .any(|provider| provider.name == "CPU")
    );
    assert_eq!(supervisor.echo("transport-ok").unwrap(), "transport-ok");
    supervisor.heartbeat().unwrap();
}

#[test]
fn graceful_shutdown_terminates_child() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    supervisor.heartbeat().unwrap();
    assert!(supervisor.is_spawned());
    supervisor.shutdown().unwrap();
    assert!(!supervisor.is_spawned());
    assert_eq!(supervisor.health(), WorkerHealth::IntentionallyClosed);
}

#[test]
fn crash_restarts_then_permanently_degrades_without_panic() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    assert_eq!(supervisor.echo("first").unwrap(), "first");
    assert!(matches!(
        supervisor.debug_crash_for_test(),
        Err(MlError::Protocol(_)) | Err(MlError::Io(_))
    ));
    assert_eq!(supervisor.health(), WorkerHealth::Crashed);
    assert_eq!(supervisor.echo("after-restart").unwrap(), "after-restart");
    assert!(matches!(
        supervisor.debug_crash_for_test(),
        Err(MlError::Protocol(_)) | Err(MlError::Io(_))
    ));
    assert_eq!(supervisor.health(), WorkerHealth::PermanentlyUnavailable);
    assert!(matches!(
        supervisor.echo("degraded"),
        Err(MlError::PermanentlyUnavailable)
    ));
}

#[test]
fn delayed_worker_response_times_out_and_host_degrades() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    assert!(matches!(
        supervisor.debug_sleep_for_test(2_000),
        Err(MlError::Timeout)
    ));
    assert_eq!(supervisor.health(), WorkerHealth::Crashed);
    assert_eq!(supervisor.echo("recovered").unwrap(), "recovered");
}
