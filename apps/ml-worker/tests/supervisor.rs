//! ML worker process lifecycle and IPC regression tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use float_ml::{
    AudioInput, DenoiseJob, DenoiseMethod, EmbeddingInput, EmbeddingJob, EmbeddingModelSpec,
    EpDetectionMode, MlError, MlWorkerSupervisor, SeparationJob, SeparationMethod,
    SupervisorConfig, WorkerHealth,
};

fn worker_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ml-worker"))
}

fn training_python(workspace_root: &Path) -> PathBuf {
    let candidates = [
        workspace_root.join("training_venv/Scripts/python.exe"),
        workspace_root.join("training_venv/bin/python"),
    ];
    candidates
        .into_iter()
        .find(|candidate| candidate.exists())
        .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "python" } else { "python3" }))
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

fn dynamic_embedding_model_path() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "float-ml-dynamic-embedding-{}-{stamp}.onnx",
        std::process::id()
    ))
}

fn denoise_job() -> DenoiseJob {
    let mut samples = vec![0.01; 480];
    for (index, sample) in samples.iter_mut().enumerate().take(240).skip(120) {
        let phase = index as f32 / 480.0 * std::f32::consts::TAU * 32.0;
        *sample = phase.sin() * 0.5;
    }
    DenoiseJob {
        input: AudioInput::Pcm {
            samples,
            sample_rate_hz: 48_000,
            channels: 1,
        },
        method: DenoiseMethod::ClassicalNoiseGate,
    }
}

fn stereo_separation_samples() -> Vec<f32> {
    let mut samples = Vec::with_capacity(960);
    for index in 0..480 {
        let center = (index as f32 / 480.0 * std::f32::consts::TAU * 8.0).sin() * 0.4;
        let side = (index as f32 / 480.0 * std::f32::consts::TAU * 17.0).sin() * 0.2;
        samples.extend([center + side, center - side]);
    }
    samples
}

fn write_stereo_fixture_wav(samples: &[f32]) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "float-ml-worker-separation-{}.wav",
        std::process::id()
    ));
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
    path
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
fn production_sized_pcm_uses_bounded_file_transfer_and_reaches_worker() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let model_path = dynamic_embedding_model_path();
    let script = r#"
import sys
import onnx
from onnx import TensorProto, helper
audio = helper.make_tensor_value_info("audio", TensorProto.FLOAT, [1, "samples"])
embedding = helper.make_tensor_value_info("embedding", TensorProto.FLOAT, [1])
node = helper.make_node("ReduceMean", ["audio"], ["embedding"], axes=[1], keepdims=0)
graph = helper.make_graph([node], "dynamic_embedding_fixture", [audio], [embedding])
model = helper.make_model(graph, producer_name="float-ml-test", opset_imports=[helper.make_operatorsetid("", 11)])
model.ir_version = 10
onnx.checker.check_model(model)
onnx.save(model, sys.argv[1])
"#;
    let status = std::process::Command::new(training_python(&workspace_root))
        .arg("-c")
        .arg(script)
        .arg(&model_path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "could not build dynamic embedding fixture"
    );

    let mut supervisor = MlWorkerSupervisor::new(config());
    let output = supervisor
        .embed(EmbeddingJob {
            model: EmbeddingModelSpec {
                model_id: "dynamic-fixture".to_owned(),
                model_version: "1".to_owned(),
                model_path: model_path.clone(),
            },
            input: EmbeddingInput::Pcm {
                // Serialized PCM exceeds the 1 MiB IPC frame limit.
                samples: vec![0.25; 300_000],
                sample_rate_hz: 48_000,
                channels: 2,
                proxy_hash: "production-sized-pcm".to_owned(),
            },
        })
        .unwrap();
    assert_eq!(output.vector.len(), 1);
    assert!((output.vector[0] - 0.25).abs() < 0.001);
    supervisor.shutdown().unwrap();
    std::fs::remove_file(model_path).unwrap();
}

#[test]
fn oversized_dynamic_embedding_output_is_structured_and_worker_stays_available() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let model_path = dynamic_embedding_model_path();
    let script = r#"
import sys
import onnx
from onnx import TensorProto, helper
audio = helper.make_tensor_value_info("audio", TensorProto.FLOAT, [1, "samples"])
embedding = helper.make_tensor_value_info("embedding", TensorProto.FLOAT, [1, "samples"])
node = helper.make_node("Identity", ["audio"], ["embedding"])
graph = helper.make_graph([node], "oversized_embedding_fixture", [audio], [embedding])
model = helper.make_model(graph, producer_name="float-ml-test", opset_imports=[helper.make_operatorsetid("", 11)])
model.ir_version = 10
onnx.checker.check_model(model)
onnx.save(model, sys.argv[1])
"#;
    let status = std::process::Command::new(training_python(&workspace_root))
        .arg("-c")
        .arg(script)
        .arg(&model_path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "could not build oversized-output embedding fixture"
    );

    let mut supervisor = MlWorkerSupervisor::new(config());
    let result = supervisor.embed(EmbeddingJob {
        model: EmbeddingModelSpec {
            model_id: "oversized-dynamic-fixture".to_owned(),
            model_version: "1".to_owned(),
            model_path: model_path.clone(),
        },
        input: EmbeddingInput::Pcm {
            samples: vec![0.25; 100_000],
            sample_rate_hz: 48_000,
            channels: 1,
            proxy_hash: "oversized-output".to_owned(),
        },
    });
    assert!(matches!(
        result,
        Err(MlError::Protocol(message)) if message.contains("embedding output exceeds limit")
    ));
    assert_eq!(supervisor.health(), WorkerHealth::Available);
    supervisor.heartbeat().unwrap();
    supervisor.shutdown().unwrap();
    std::fs::remove_file(model_path).unwrap();
}

#[test]
fn embedding_pads_partial_fixed_width_tail_without_discounting_constant_signal() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let mut full_window = fixture_job("tail-full-window");
    let EmbeddingInput::Pcm { samples, .. } = &mut full_window.input else {
        unreachable!();
    };
    *samples = vec![1.0; 8];
    let expected = supervisor.embed(full_window).unwrap();

    let mut job = fixture_job("tail-repeat");
    let EmbeddingInput::Pcm { samples, .. } = &mut job.input else {
        unreachable!();
    };
    *samples = vec![1.0; 9];

    let output = supervisor.embed(job).unwrap();
    assert_eq!(output.vector, expected.vector);
    supervisor.shutdown().unwrap();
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
fn denoise_job_round_trips_over_ipc_and_returns_audio() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let output = supervisor.denoise(denoise_job()).unwrap();
    assert_eq!(output.method, DenoiseMethod::ClassicalNoiseGate);
    assert_eq!(output.audio.sample_rate_hz, 48_000);
    assert_eq!(output.audio.channels, 1);
    assert_eq!(output.audio.samples.len(), 480);
    assert!(
        output.audio.samples[0].abs() < 0.01,
        "noise floor should be attenuated"
    );
}

#[test]
fn denoise_classical_method_is_deterministic() {
    let mut supervisor = MlWorkerSupervisor::new(config());
    let first = supervisor.denoise(denoise_job()).unwrap();
    let second = supervisor.denoise(denoise_job()).unwrap();
    assert_eq!(first, second);
}

#[test]
fn separation_job_round_trips_over_ipc_and_returns_two_stems_from_wav() {
    let samples = stereo_separation_samples();
    let path = write_stereo_fixture_wav(&samples);
    let mut supervisor = MlWorkerSupervisor::new(config());
    let output = supervisor
        .separate(SeparationJob {
            input: AudioInput::WavPath { path: path.clone() },
            method: SeparationMethod::MidSideTwoStem,
        })
        .unwrap();
    let _ = std::fs::remove_file(path);

    assert_eq!(output.method, SeparationMethod::MidSideTwoStem);
    assert_eq!(output.stems.len(), 2);
    assert_eq!(output.stems[0].name, "mid");
    assert_eq!(output.stems[1].name, "side");
    for stem in &output.stems {
        assert_eq!(stem.audio.sample_rate_hz, 48_000);
        assert_eq!(stem.audio.channels, 2);
        assert_eq!(stem.audio.samples.len(), samples.len());
    }
    assert!(
        output.stems[1]
            .audio
            .samples
            .iter()
            .any(|sample| sample.abs() > 0.05),
        "side material should be present in accompaniment stem"
    );
}

#[test]
fn offline_jobs_degrade_when_worker_is_unavailable() {
    let mut config = SupervisorConfig::new("missing-ml-worker");
    config.restart_policy.max_starts = 0;
    let mut supervisor = MlWorkerSupervisor::new(config);
    assert!(matches!(
        supervisor.denoise(denoise_job()),
        Err(MlError::PermanentlyUnavailable)
    ));
    assert_eq!(supervisor.health(), WorkerHealth::PermanentlyUnavailable);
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

#[test]
fn param_inference_job_round_trips_over_ipc() {
    let onnx_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../training/out/smoke/audio_to_parameters.onnx");
    if !onnx_path.exists() {
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let _ = std::process::Command::new(training_python(&workspace_root))
            .arg("training/smoke.py")
            .current_dir(workspace_root)
            .status();
    }
    if !onnx_path.exists() {
        println!("Skipping param_inference_job_round_trips_over_ipc because ONNX model is missing");
        return;
    }

    let mut supervisor = MlWorkerSupervisor::new(config());
    let job = float_ml::ParamInferenceJob {
        model: float_ml::ParamModelSpec {
            model_id: "audio-to-parameters".to_owned(),
            model_version: "1".to_owned(),
            model_path: onnx_path,
        },
        features: vec![0.0; 18],
    };
    let output = supervisor.param_inference(job).unwrap();
    assert_eq!(output.model_id, "audio-to-parameters");
    assert_eq!(output.model_version, "1");
    assert_eq!(output.parameters.len(), 5);
    for val in &output.parameters {
        assert!(val.is_finite());
    }
}

#[test]
fn mix_restore_model_matches_python_and_rejects_wrong_width() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let smoke = workspace_root.join("training/out/smoke");
    let onnx_path = smoke.join("mix_restore.onnx");
    let expected_path = smoke.join("mix_restore_expected.json");
    if !onnx_path.exists() || !expected_path.exists() {
        let _ = std::process::Command::new(training_python(&workspace_root))
            .arg("training/mix_restore_smoke.py")
            .current_dir(&workspace_root)
            .status();
    }
    if !onnx_path.exists() || !expected_path.exists() {
        println!("Skipping mix-restore worker test because the smoke model is missing");
        return;
    }
    let expected: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&expected_path).unwrap()).unwrap();
    let as_f32 = |key: &str| -> Vec<f32> {
        expected[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_f64().unwrap() as f32)
            .collect()
    };
    let model = float_ml::ParamModelSpec {
        model_id: "mix-restore".to_owned(),
        model_version: "2".to_owned(),
        model_path: onnx_path,
    };

    let mut supervisor = MlWorkerSupervisor::new(config());
    let output = supervisor
        .param_inference(float_ml::ParamInferenceJob {
            model: model.clone(),
            features: as_f32("features"),
        })
        .unwrap();
    let correction = as_f32("correction");
    assert_eq!(output.parameters.len(), correction.len());
    for (actual, wanted) in output.parameters.iter().zip(&correction) {
        // CoreML may run in reduced precision; the tolerance still catches a
        // wrong input order or a mismatched normalization.
        assert!(
            (actual - wanted).abs() < 1.0e-2,
            "worker {actual} vs python {wanted}"
        );
    }

    let wrong_width = supervisor.param_inference(float_ml::ParamInferenceJob {
        model,
        features: vec![0.0; 18],
    });
    assert!(
        wrong_width.is_err(),
        "an 18-feature v1 vector must not reach a v2 model"
    );
}

#[test]
fn refine_inference_job_round_trips_over_ipc() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let onnx_path = workspace_root.join("training/out/smoke/refine_adjustment.onnx");
    if !onnx_path.exists() {
        let _ = std::process::Command::new(training_python(&workspace_root))
            .arg("training/refine_smoke.py")
            .current_dir(&workspace_root)
            .status();
    }
    if !onnx_path.exists() {
        println!(
            "Skipping refine_inference_job_round_trips_over_ipc because ONNX model is missing"
        );
        return;
    }

    let mut supervisor = MlWorkerSupervisor::new(config());
    let job = float_ml::RefineInferenceJob {
        model: float_ml::RefineModelSpec {
            model_id: "refine-adjustment".to_owned(),
            model_version: "1".to_owned(),
            model_path: onnx_path,
        },
        features: vec![0.0; 22],
    };
    let output = supervisor.refine_inference(job).unwrap();
    assert_eq!(output.model_id, "refine-adjustment");
    assert_eq!(output.model_version, "1");
    assert_eq!(output.parameters.len(), 5);
    for val in &output.parameters {
        assert!(val.is_finite());
    }
}

#[test]
fn embedding_uses_audio_after_first_eight_samples() {
    let mut supervisor = MlWorkerSupervisor::new(fallback_config());
    let mut job = fixture_job("pcm-all-windows");
    if let EmbeddingInput::Pcm { samples, .. } = &mut job.input {
        samples.extend([10.0; 8]);
    }
    let output = supervisor.embed(job).unwrap();
    assert!((output.vector[0] - 7.25).abs() < 0.001);
}

#[test]
fn embedding_cache_evicts_oldest_entry_at_capacity() {
    let mut supervisor = MlWorkerSupervisor::new(fallback_config());
    for index in 0..129 {
        supervisor
            .embed(fixture_job(&format!("bounded-{index}")))
            .unwrap();
    }
    assert_eq!(supervisor.embedding_cache_stats().entries, 128);
    assert!(
        supervisor
            .embed(fixture_job("bounded-128"))
            .unwrap()
            .cache_hit
    );
    assert!(
        !supervisor
            .embed(fixture_job("bounded-0"))
            .unwrap()
            .cache_hit
    );
}
