//! Stress successive graph adoption while a real sandbox helper owns audio state.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use float_core::{
    AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
    Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MidiClipContent,
    MixerState, Note, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    StretchMode, TICKS_PER_QUARTER, TempoMap, TimeSignature, Track, TrackId, TrackKind,
    TrackMixState,
};
use float_engine::{GraphCompiler, PlaybackMedia, PlaybackRuntime, WorkerPoolConfig};
use float_media::MediaBuffer;
use float_plugin_sandbox::SandboxQuiescenceTestGate;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 64;
const GRAPH_SWAPS: u64 = 1_000;
const FOREIGN_INSTANCE: u128 = 0xafa0_0005;
static SANDBOX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn audit_process(rt: &mut float_engine::RtProcessor, output: &mut [f32]) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(output));
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "RT callback allocated or freed memory"
    );
}

fn calibrate_allocator_audit() {
    assert_no_alloc::reset_violation_count();
    let allocation = Box::new(0x5a_u8);
    std::hint::black_box(&allocation);
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(allocation);
    assert_eq!(assert_no_alloc::violation_count(), 0);

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        let allocation = Box::new(0x5a_u8);
        std::hint::black_box(&allocation);
        drop(allocation);
    });
    assert!(
        assert_no_alloc::violation_count() >= 2,
        "audit must count allocation and free"
    );
    assert_no_alloc::reset_violation_count();
}

fn require_rebuilt_host() -> PathBuf {
    let host = std::env::var_os("FLOAT_PLUGIN_HOST")
        .map(PathBuf::from)
        .expect("FLOAT_PLUGIN_HOST must point to this worktree's rebuilt float-plugin-host");
    assert!(
        host.is_file(),
        "rebuilt helper does not exist: {}",
        host.display()
    );
    let test_exe = std::env::current_exe().expect("integration test executable path");
    let profile_dir = test_exe
        .ancestors()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name == "debug" || name == "release")
        })
        .expect("Cargo test executable must be under a debug or release target profile")
        .canonicalize()
        .expect("test target profile must resolve");
    let host_real = host.canonicalize().expect("helper path must resolve");
    assert_eq!(
        host_real.parent(),
        Some(profile_dir.as_path()),
        "FLOAT_PLUGIN_HOST must be the helper rebuilt beside this exact test executable"
    );
    if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
        let target_dir = PathBuf::from(target_dir)
            .canonicalize()
            .expect("CARGO_TARGET_DIR must resolve");
        assert!(
            profile_dir.starts_with(&target_dir),
            "test executable is outside CARGO_TARGET_DIR"
        );
    }
    host_real
}

fn fixture() -> (Project, PlaybackMedia) {
    let project_id = ProjectId::from_uuid(Uuid::from_u128(0xafa0_0001));
    let foreign_track_id = TrackId::from_uuid(Uuid::from_u128(0xafa0_0002));
    let synth_track_id = TrackId::from_uuid(Uuid::from_u128(0xafa0_0003));
    let media_id = MediaId::from_uuid(Uuid::from_u128(0xafa0_0004));
    let media = MediaAsset::new(
        media_id,
        None,
        "media/stress-source.wav",
        "stress-source",
        MediaStorageMode::CopiedOriginal,
    );

    // Both audible sources begin after the deterministic gate check at sample zero.
    let start = BeatTick::new(TICKS_PER_QUARTER * 8).unwrap();
    let audio_clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xafa0_0006)),
        ClipPlacement::Musical { start },
        ClipExtent::Musical {
            len: BeatTick::new(19_200).unwrap(),
        },
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 20_000, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let foreign = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(FOREIGN_INSTANCE)),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-quiescence-test".into(),
        },
        "real-quiescence-tenant",
        0,
    );
    let mut reverb = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(0xafa0_0007)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.reverb".into(),
        },
        "adopted-reverb",
        1,
    );
    reverb.set_param("mix".into(), 1.0);
    let foreign_track = Track::from_parts(
        foreign_track_id,
        TrackKind::Audio,
        "foreign chain and reverb",
        vec![audio_clip],
        vec![foreign, reverb],
        vec![],
        TrackMixState::default(),
    );
    let note = Note {
        channel: 0,
        start: BeatTick::ZERO,
        len: BeatTick::new(TICKS_PER_QUARTER * 4).unwrap(),
        key: 60,
        velocity: 112,
    };
    let midi_clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xafa0_0008)),
        ClipPlacement::Musical { start },
        ClipExtent::Musical {
            len: BeatTick::new(TICKS_PER_QUARTER * 4).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes: vec![note],
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(TICKS_PER_QUARTER * 4).unwrap(),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let synth = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(0xafa0_0009)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".into(),
        },
        "active-synth",
        0,
    );
    let synth_track = Track::from_parts(
        synth_track_id,
        TrackKind::Midi,
        "held built-in note",
        vec![midi_clip],
        vec![synth],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![foreign_track, synth_track],
        MixerState::default(),
        vec![media],
    )
    .unwrap();
    let samples = vec![0.25_f32; 20_000];
    let playback = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 1, SAMPLE_RATE).unwrap(),
    )]);
    (project, playback)
}

fn wait_for_helper_completion(rt: &float_engine::RtProcessor, instance: InstanceId, phase: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if rt.sandbox_submission_completed_for_test(instance) == Some(true) {
            return;
        }
        if Instant::now() >= deadline {
            assert_eq!(
                rt.sandbox_submission_completed_for_test(instance),
                Some(true),
                "real helper submission did not complete before {phase} deadline"
            );
        }
        thread::yield_now();
    }
}

#[test]
fn real_foreign_activation_survives_one_thousand_builtin_state_adoptions() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _host = require_rebuilt_host();
    calibrate_allocator_audit();

    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _gate_cleanup = GateCleanup(&gate);

    let (project, media) = fixture();
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; BLOCK_FRAMES * 2];
    audit_process(&mut rt, &mut output);
    assert!(
        output
            .iter()
            .all(|sample| sample.is_finite() && *sample == 0.0)
    );
    let tenant = InstanceId::from_uuid(Uuid::from_u128(FOREIGN_INSTANCE));

    let gate_deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() && Instant::now() < gate_deadline {
        thread::yield_now();
    }
    assert!(
        gate.entered(),
        "rebuilt foreign helper did not enter its gate"
    );
    let frozen_sequence = rt
        .sandbox_submission_sequence_for_test(tenant)
        .expect("real sandbox chain must expose its submitted sequence");

    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    output.fill(1.0);
    audit_process(&mut rt, &mut output);
    assert!(
        output
            .iter()
            .all(|sample| sample.is_finite() && *sample == 0.0)
    );
    assert_eq!(rt.active_generation_for_test(), Some(1));
    assert_eq!(
        rt.sandbox_submission_sequence_for_test(tenant),
        Some(frozen_sequence)
    );

    gate.release();
    wait_for_helper_completion(&rt, tenant, "gate release");
    let release_deadline = Instant::now() + Duration::from_secs(5);
    while rt.active_generation_for_test() != Some(2) && Instant::now() < release_deadline {
        // Wait for the real helper to finish before submitting another input.
        output.fill(0.0);
        audit_process(&mut rt, &mut output);
        wait_for_helper_completion(&rt, tenant, "first activation callback");
    }
    assert_eq!(rt.active_generation_for_test(), Some(2));
    assert_eq!(
        runtime.activation_status().callback_active_generation,
        Some(2)
    );

    // Derive the source boundary from the fixture tempo map rather than a callback magic number.
    let source_start = BeatTick::new(TICKS_PER_QUARTER * 8).unwrap();
    let source_end = BeatTick::new(source_start.get() + 19_200).unwrap();
    let note_end = BeatTick::new(source_start.get() + TICKS_PER_QUARTER * 4).unwrap();
    let tempo_map = project.meta().tempo_map();
    let start_sample = tempo_map.beat_to_sample(source_start).get();
    let source_end_sample = tempo_map.beat_to_sample(source_end).get();
    let note_end_sample = tempo_map.beat_to_sample(note_end).get();
    assert!(source_end_sample > start_sample);
    assert!(note_end_sample > start_sample);
    assert!(source_end_sample < note_end_sample);
    let callbacks_to_source = (start_sample.max(0) as usize).div_ceil(BLOCK_FRAMES);
    for _ in 0..=callbacks_to_source {
        output.fill(0.0);
        audit_process(&mut rt, &mut output);
        wait_for_helper_completion(&rt, tenant, "source warmup callback");
    }
    let meter_peak = |meters: &[(TrackId, f32, f32)], track: TrackId| {
        meters
            .iter()
            .find(|meter| meter.0 == track)
            .map(|meter| meter.1.max(meter.2))
            .unwrap_or(0.0)
    };
    let foreign_track = project.tracks()[0].id();
    let synth_track = project.tracks()[1].id();
    let mut source_meters = runtime.take_track_meters();
    // The wet reverb can be silent at the clip's first input frame. Observe
    // actual per-track output after the real source end before stressing the
    // retained tail, while reserving enough held-note frames for all swaps.
    let latest_stress_start =
        (note_end_sample.max(0) as u64).saturating_sub(GRAPH_SWAPS * BLOCK_FRAMES as u64);
    assert!(latest_stress_start > source_end_sample.max(0) as u64);
    while (meter_peak(&source_meters, foreign_track) <= 1.0e-6
        || meter_peak(&source_meters, synth_track) <= 1.0e-6
        || runtime.transport().position() <= source_end_sample.max(0) as u64)
        && runtime.transport().position() < latest_stress_start
    {
        output.fill(0.0);
        audit_process(&mut rt, &mut output);
        wait_for_helper_completion(&rt, tenant, "observed wet-tail warmup");
        source_meters = runtime.take_track_meters();
    }
    assert!(
        meter_peak(&source_meters, synth_track) > 1.0e-6,
        "synth track had no measured source energy"
    );
    assert!(
        meter_peak(&source_meters, foreign_track) > 1.0e-6,
        "foreign track had no measured source energy"
    );
    let mut synth_seen = false;
    let mut tail_seen_after_source_end = false;
    let mut successful_activations = 0_u64;
    for generation in 3..=(GRAPH_SWAPS + 2) {
        let candidate = compiler
            .compile_reusing(
                &project,
                &media,
                generation,
                &runtime.builtin_processor_pool(&project),
            )
            .unwrap();
        runtime.publish(candidate);
        output.fill(0.0);
        audit_process(&mut rt, &mut output);
        wait_for_helper_completion(&rt, tenant, "swap activation callback");
        let activation_deadline = Instant::now() + Duration::from_secs(5);
        while rt.active_generation_for_test() != Some(generation)
            && Instant::now() < activation_deadline
        {
            // Observe actual helper completion before asking the next normal callback.
            wait_for_helper_completion(&rt, tenant, "swap helper completion");
            output.fill(0.0);
            audit_process(&mut rt, &mut output);
            wait_for_helper_completion(&rt, tenant, "swap callback completion");
        }
        assert_eq!(rt.active_generation_for_test(), Some(generation));
        successful_activations += 1;
        assert!(output.iter().all(|sample| sample.is_finite()));
        let meters = runtime.take_track_meters();
        let synth_peak = meter_peak(&meters, synth_track);
        synth_seen |= synth_peak > 1.0e-6;
        assert!(
            synth_peak > 1.0e-6,
            "surviving built-in synth was not offered/adopted at generation {generation}"
        );
        let current_callback_end = runtime.transport().position() as i64;
        assert!(
            current_callback_end < note_end_sample,
            "the MIDI note must still be held during every accepted swap"
        );
        if current_callback_end > source_end_sample {
            tail_seen_after_source_end |= meter_peak(&meters, foreign_track) > 1.0e-6;
        }
    }
    assert!(
        synth_seen,
        "built-in synth energy did not survive graph adoption"
    );
    assert!(
        tail_seen_after_source_end,
        "foreign track with reverb produced no measured tail after the audio source ended"
    );
    assert_eq!(rt.active_generation_for_test(), Some(GRAPH_SWAPS + 2));
    assert_eq!(successful_activations, GRAPH_SWAPS);

    drop(rt);
    runtime.shutdown().unwrap();
}

struct GateCleanup<'a>(&'a SandboxQuiescenceTestGate);

impl Drop for GateCleanup<'_> {
    fn drop(&mut self) {
        self.0.release();
        float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    }
}
