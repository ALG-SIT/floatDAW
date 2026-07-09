//! ML worker process lifecycle and IPC regression tests.

use std::path::Path;
use std::time::Duration;

use float_ml::{
    EmbeddingInput, EmbeddingJob, EmbeddingModelSpec, EpDetectionMode, MlError, MlWorkerSupervisor,
    SupervisorConfig, WorkerHealth,
};

fn worker_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ml-worker"))
}

fn config() -> SupervisorConfig {
    let mut config = SupervisorConfig::new(worker_binary());
    config.request_timeout = Duration::from_secs(5);
    config.shutdown_timeout = Duration::from_millis(500);
    config.restart_policy.max_starts = 2;
    config.restart_policy.backoff = Duration::from_millis(10);
    config
}

fn timeout_config() -> SupervisorConfig {
    let mut config = config();
    config.request_timeout = Duration::from_secs(1);
    config
}

fn fallback_config() -> SupervisorConfig {
    let mut config = config();
    config.environment.push((
        "FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP".to_owned(),
        "1".to_owned(),
    ));
    config
}

fn fixture_model() -> EmbeddingModelSpec {
    EmbeddingModelSpec {
        model_id: "tiny-fixture".to_owned(),
        model_version: "1".to_owned(),
        model_path: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/float-ml/tests/fixtures/tiny_embedding.onnx"),
    }
}

fn fixture_job(proxy_hash: &str) -> EmbeddingJob {
    EmbeddingJob {
        model: fixture_model(),
        input: EmbeddingInput::Pcm {
            samples: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
            sample_rate_hz: 48_000,
            channels: 1,
            proxy_hash: proxy_hash.to_owned(),
        },
    }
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
fn runtime_ep_detection_reports_selected_provider() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let capabilities = supervisor.get_capabilities().unwrap();
    assert_eq!(capabilities.ep_detection, EpDetectionMode::RuntimeProbe);
    assert!(
        matches!(
            capabilities.selected_execution_provider.as_deref(),
            Some("CoreML" | "CPU")
        ),
        "unexpected selected provider: {:?}",
        capabilities.selected_execution_provider
    );
    assert!(
        capabilities
            .execution_providers
            .iter()
            .any(|provider| provider.name == "CPU" && provider.detected)
    );
}

#[test]
fn embedding_job_round_trips_over_ipc_with_fixture_model() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let output = supervisor.embed(fixture_job("pcm-fixture-a")).unwrap();
    assert_eq!(output.vector.len(), 4);
    assert_eq!(output.model_id, "tiny-fixture");
    assert_eq!(output.model_version, "1");
    assert!(matches!(output.ep_id.as_str(), "CoreML" | "CPU"));
    assert!(!output.cache_hit);
    assert!((output.vector[0] - 4.5).abs() < 0.001);
}

#[test]
fn embedding_cache_hit_does_not_recompute_same_key() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let first = supervisor.embed(fixture_job("pcm-fixture-cache")).unwrap();
    let second = supervisor.embed(fixture_job("pcm-fixture-cache")).unwrap();
    assert!(!first.cache_hit);
    assert!(second.cache_hit);
    assert_eq!(first.cache_key, second.cache_key);
    assert_eq!(first.vector, second.vector);
    assert_eq!(
        supervisor
            .debug_embedding_invocation_count_for_test()
            .unwrap(),
        1
    );
    let stats = supervisor.embedding_cache_stats();
    assert_eq!(stats.entries, 1);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 1);
}

#[test]
fn ep_initialization_failure_falls_back_to_cpu() {
    let mut supervisor = MlWorkerSupervisor::new(fallback_config());
    let output = supervisor
        .embed(fixture_job("pcm-fixture-fallback"))
        .unwrap();
    assert_eq!(output.ep_id, "CPU");
    assert_eq!(output.vector.len(), 4);
    assert_eq!(supervisor.health(), WorkerHealth::Available);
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
    let mut supervisor = MlWorkerSupervisor::new(timeout_config());
    assert!(matches!(
        supervisor.debug_sleep_for_test(2_000),
        Err(MlError::Timeout)
    ));
    assert_eq!(supervisor.health(), WorkerHealth::Crashed);
    assert_eq!(supervisor.echo("recovered").unwrap(), "recovered");
}
