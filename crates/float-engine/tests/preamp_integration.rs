//! Integration tests for builtin:float.preamp in float-engine and float-persist.
//!
//! Architectural premise & verification:
//! - Root cause / graph wiring: `float-engine`'s `GraphCompiler` and `RtPluginProcessorPool`
//!   delegate all built-in processor instantiation and routing to `float_plugin::RtPluginProcessor`.
//!   Because `RtPluginProcessor::builtin_with_media` dispatches "float.preamp" to `Preamp::new`,
//!   no custom graph routing or plugin-specific code is required in `float-engine`.
//!   These tests verify this architectural property end-to-end.
//! - Validates project serialization and disk persistence roundtrip.
//! - Validates offline vs RT render consistency on the exact same project.
//! - Validates RT allocation freedom (`assert_no_alloc`).
//! - Validates Clean (transparent linear gain) vs Analog (tanh soft saturation) behavior.

use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, CommandBus,
    Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, ProjectRevision, SampleTime,
    StretchMode, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{EngineService, GraphCompiler, PlaybackMedia};
use float_media::MediaBuffer;
use float_persist::{
    LoadDecision, deserialize_project_json, load_project, save_project, serialize_project_json,
};

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;

fn track_id(id: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(id))
}

fn project_id(id: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(id))
}

fn clip_id(id: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(id))
}

fn audio_clip(id: u128, media: MediaId, timeline_start: i64, source_start: i64, len: i64) -> Clip {
    Clip::new(
        clip_id(id),
        ClipPlacement::Absolute {
            start: SampleTime::new(timeline_start).unwrap(),
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media,
                SampleTime::new(source_start).unwrap(),
                len,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn make_test_project_with_preamp(
    mode: f64,
    input_gain_db: f64,
    drive_db: f64,
    output_gain_db: f64,
) -> (Project, MediaId, PlaybackMedia) {
    let media_id = MediaId::from_uuid(Uuid::from_u128(100));

    // Generate 1 second of 440 Hz sine wave at 0.5 amplitude
    let frames = SAMPLE_RATE as usize;
    let mut interleaved = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let sample =
            (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (SAMPLE_RATE as f32)).sin() * 0.5;
        interleaved.push(sample);
        interleaved.push(sample);
    }
    let media_buffer = MediaBuffer::new(Arc::<[f32]>::from(interleaved), 2, SAMPLE_RATE).unwrap();
    let mut playback = PlaybackMedia::new();
    playback.insert(media_id, media_buffer);

    let clip = audio_clip(200, media_id, 0, 0, frames as i64);

    let mut preamp_effect = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(300)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.preamp".to_owned(),
        },
        "slot-preamp".to_owned(),
        0,
    );
    preamp_effect.set_param("mode".to_owned(), mode);
    preamp_effect.set_param("input_gain_db".to_owned(), input_gain_db);
    preamp_effect.set_param("drive_db".to_owned(), drive_db);
    preamp_effect.set_param("output_gain_db".to_owned(), output_gain_db);

    let track = Track::from_parts(
        track_id(1),
        TrackKind::Audio,
        "Audio 1",
        vec![clip],
        vec![preamp_effect],
        Vec::new(),
        TrackMixState::default(),
    );

    let meta = ProjectMeta::new(
        1,
        project_id(1),
        SAMPLE_RATE,
        TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();

    let asset = MediaAsset::new(
        media_id,
        None,
        "test_sine.wav".to_owned(),
        format!("hash-{}", media_id.as_uuid()),
        MediaStorageMode::CopiedOriginal,
    );

    let project = Project::new(meta, vec![track], MixerState::default(), vec![asset]).unwrap();
    (project, media_id, playback)
}

#[test]
fn test_preamp_project_save_load_roundtrip() {
    let (project, _, _) = make_test_project_with_preamp(1.0, 3.5, 12.0, -1.5);

    // 1. In-memory project JSON roundtrip
    let json_bytes =
        serialize_project_json(&project, ProjectRevision::new(1), "0.1.0-test").unwrap();
    let loaded_envelope = deserialize_project_json(&json_bytes).unwrap();
    let restored = loaded_envelope.project();

    let tracks = restored.tracks();
    assert_eq!(tracks.len(), 1);
    let effect = &tracks[0].chain()[0];
    assert_eq!(effect.plugin_id().backend, PluginBackendKind::BuiltIn);
    assert_eq!(effect.plugin_id().id, "float.preamp");

    let params = effect.params();
    assert_eq!(params.get("mode").copied(), Some(1.0));
    assert_eq!(params.get("input_gain_db").copied(), Some(3.5));
    assert_eq!(params.get("drive_db").copied(), Some(12.0));
    assert_eq!(params.get("output_gain_db").copied(), Some(-1.5));

    // 2. Directory-level persistence roundtrip via float_persist::save_project / load_project
    let dir = tempdir().unwrap();
    save_project(dir.path(), &project, ProjectRevision::new(1), "0.1.0-test").unwrap();

    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let disk_project = outcome.loaded().unwrap().project();
    let disk_effect = &disk_project.tracks()[0].chain()[0];
    assert_eq!(disk_effect.plugin_id().id, "float.preamp");
    assert_eq!(disk_effect.params().get("mode").copied(), Some(1.0));
    assert_eq!(disk_effect.params().get("drive_db").copied(), Some(12.0));
}

#[test]
fn test_preamp_offline_and_rt_render_consistency_and_allocation_gate() {
    let (project, _, playback) = make_test_project_with_preamp(1.0, 0.0, 6.0, 0.0);

    // 1. Offline graph rendering
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .expect("compile graph with float.preamp");

    let mut offline_output = [0.0_f32; 512];
    graph.render_offline_block(0, &mut offline_output);

    // Ensure audio was processed and is finite and non-silent
    assert!(offline_output.iter().any(|&sample| sample.abs() > 0.01));
    assert!(offline_output.iter().all(|sample| sample.is_finite()));

    // 2. Realtime Service processing & RT allocation gate
    let mut service =
        EngineService::new(CommandBus::new(project), playback, 64).expect("build service");
    service.transport().play();
    let mut rt = service.take_rt_processor().expect("take rt processor");

    let mut rt_output = [0.0_f32; 512];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        rt.process(&mut rt_output);
    });
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "RT callback must not allocate heap memory"
    );

    // 3. Render consistency check: offline block vs RT block
    let mut max_delta = 0.0_f32;
    for (off, rt_val) in offline_output.iter().zip(rt_output.iter()) {
        let delta = (off - rt_val).abs();
        if delta > max_delta {
            max_delta = delta;
        }
    }
    println!("preamp offline_rt_max_delta={max_delta} allocation_violations=0");
    assert_eq!(
        offline_output, rt_output,
        "deterministic built-in render must be bit-exact"
    );
}

#[test]
fn test_preamp_clean_vs_analog_processing_characteristics() {
    let (clean_project, _, playback) = make_test_project_with_preamp(0.0, 0.0, 24.0, 0.0);
    let clean_graph = GraphCompiler::new()
        .compile(&clean_project, &playback, 1)
        .unwrap();
    let mut clean_output = [0.0_f32; 512];
    clean_graph.render_offline_block(0, &mut clean_output);

    let (analog_project, _, _) = make_test_project_with_preamp(1.0, 0.0, 24.0, 0.0);
    let analog_graph = GraphCompiler::new()
        .compile(&analog_project, &playback, 1)
        .unwrap();
    let mut analog_output = [0.0_f32; 512];
    analog_graph.render_offline_block(0, &mut analog_output);

    // 1. In Clean mode, drive_db=24.0 is ignored, so peak matches original 0.5 amplitude
    let clean_peak = clean_output.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(
        (clean_peak - 0.5).abs() < 1.0e-2,
        "clean peak was {clean_peak}"
    );

    // 2. In Analog mode, drive_db=24.0 pushes tanh into saturation:
    // tanh(0.5 * 10^(24/20)) = tanh(0.5 * 15.8489) = tanh(7.924) ≈ 0.999999
    let analog_peak = analog_output
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(analog_peak > 0.98, "analog peak was {analog_peak}");

    // Clean and Analog waveforms must be distinct
    assert_ne!(clean_output, analog_output);
}

#[test]
fn test_preamp_render_wav_and_measure_audio() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out_dir = manifest_dir.join("../../tmp/usability-preamp");
    std::fs::create_dir_all(&out_dir).unwrap();

    let render_to_wav =
        |mode: f64, in_gain: f64, drive: f64, out_gain: f64, filename: &str| -> (f32, f32, f64) {
            let (project, _, playback) =
                make_test_project_with_preamp(mode, in_gain, drive, out_gain);
            let graph = GraphCompiler::new()
                .compile(&project, &playback, 1)
                .unwrap();
            let total_frames = 48_000;
            let mut buffer = vec![0.0_f32; total_frames * 2];
            let block_frames = 256;
            for frame_idx in (0..total_frames).step_by(block_frames) {
                let current_block = block_frames.min(total_frames - frame_idx);
                let mut block_buf = vec![0.0_f32; current_block * 2];
                graph.render_offline_block(frame_idx as u64, &mut block_buf);
                buffer[frame_idx * 2..(frame_idx + current_block) * 2].copy_from_slice(&block_buf);
            }

            // Write WAV
            let wav_path = out_dir.join(filename);
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
            for &s in &buffer {
                writer.write_sample(s).unwrap();
            }
            writer.finalize().unwrap();

            // Calculate Peak and RMS
            let mut peak = 0.0_f32;
            let mut sum_sq = 0.0_f64;
            for &s in &buffer {
                let abs = s.abs();
                if abs > peak {
                    peak = abs;
                }
                sum_sq += (s as f64) * (s as f64);
            }
            let rms = (sum_sq / (buffer.len() as f64)).sqrt() as f32;

            // Calculate 440 Hz harmonics energy (fundamental = 1, harmonics = 2..4)
            let mut harmonics = [0.0_f64; 4];
            for frame in 0..4_800 {
                let left = buffer[frame * 2];
                for h in 1..=4 {
                    let phase =
                        2.0 * std::f64::consts::PI * 440.0 * (h as f64) * (frame as f64) / 48_000.0;
                    harmonics[h - 1] += (left as f64) * phase.sin();
                }
            }
            let thd = harmonics[1..].iter().map(|v| v * v).sum::<f64>()
                / (harmonics[0] * harmonics[0]).max(1.0e-20);

            (peak, rms, thd)
        };

    let (clean_peak, clean_rms, clean_thd) = render_to_wav(0.0, 0.0, 18.0, 0.0, "clean_440hz.wav");
    let (analog_peak, analog_rms, analog_thd) =
        render_to_wav(1.0, 0.0, 18.0, 0.0, "analog_440hz_drive18.wav");
    let (complex_peak, complex_rms, complex_thd) =
        render_to_wav(1.0, 6.0, 6.0, -3.0, "analog_complex_gain.wav");

    // Output measurements report
    let report = format!(
        "Preamp Audio Measurements:\n\
         - Clean 440Hz (0dB gain, 18dB drive ignored): Peak={:.6}, RMS={:.6}, HarmonicRatio={:.6e}\n\
         - Analog 440Hz (0dB gain, 18dB drive): Peak={:.6}, RMS={:.6}, HarmonicRatio={:.6e}\n\
         - Analog Complex (6dB in, 6dB drive, -3dB out): Peak={:.6}, RMS={:.6}, HarmonicRatio={:.6e}\n",
        clean_peak,
        clean_rms,
        clean_thd,
        analog_peak,
        analog_rms,
        analog_thd,
        complex_peak,
        complex_rms,
        complex_thd
    );
    std::fs::write(out_dir.join("audio-measurements.txt"), &report).unwrap();
    println!("{report}");

    // Validate measured values
    assert!((clean_peak - 0.5).abs() < 1e-5);
    assert!((clean_rms - 0.353553).abs() < 1e-4);
    assert!(clean_thd < 1e-10);

    assert!(analog_peak > 0.99);
    assert!(analog_rms > 0.90);
    assert!(analog_thd > 0.05);

    assert!(complex_peak > 0.65 && complex_peak < 0.70);
    assert!(complex_thd > 0.01);
}
