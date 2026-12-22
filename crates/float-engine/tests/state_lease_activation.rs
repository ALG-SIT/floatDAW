//! Actual worker-watermark activation regression.
//!
//! These tests publish with the raw `PlaybackRuntime::publish` / `try_publish`, whose
//! caller must recreate the shared helpers after a transport change. The Service
//! uses a publication that admits the change once every helper is idle.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    ActivationStatus, GraphCompiler, PlaybackMedia, PlaybackRuntime, WorkerPoolConfig,
};
use float_media::MediaBuffer;
use float_plugin_sandbox::SandboxQuiescenceTestGate;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
static SANDBOX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn runtime_project(gain: f64) -> (Project, PlaybackMedia) {
    runtime_project_with_quiescence_tenant(gain, false)
}

fn runtime_project_with_quiescence_tenant(
    gain: f64,
    quiescence_tenant: bool,
) -> (Project, PlaybackMedia) {
    let project_id = ProjectId::from_uuid(Uuid::from_u128(1));
    let track_id = TrackId::from_uuid(Uuid::from_u128(2));
    let clip_id = ClipId::from_uuid(Uuid::from_u128(3));
    let media_id = MediaId::from_uuid(Uuid::from_u128(4));
    let media = MediaAsset::new(
        media_id,
        None,
        "media/constant.wav",
        "constant-0.25",
        MediaStorageMode::CopiedOriginal,
    );
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(48_000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 48_000, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut compressor = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(5)),
        PluginId {
            backend: if quiescence_tenant {
                PluginBackendKind::Vst3
            } else {
                PluginBackendKind::BuiltIn
            },
            id: if quiescence_tenant {
                "dev.floatdaw.sandbox-quiescence-test"
            } else {
                "float.comp"
            }
            .into(),
        },
        "unity-comp",
        0,
    );
    if !quiescence_tenant {
        compressor.set_param("threshold_db".into(), 0.0);
        compressor.set_param("ratio".into(), 1.0);
        compressor.set_param("makeup_gain_db".into(), 0.0);
    }
    let mut effects = vec![compressor];
    if quiescence_tenant {
        effects.push(EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(6)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-quiescence-test".into(),
            },
            "second-test-tenant",
            0,
        ));
    }
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "constant source",
        vec![clip],
        effects,
        vec![],
        TrackMixState {
            volume: Db::new(gain).unwrap(),
            ..TrackMixState::default()
        },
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
        vec![track],
        MixerState::default(),
        vec![media],
    )
    .unwrap();
    let source = vec![0.25_f32; 48_000];
    let playback = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source), 1, SAMPLE_RATE).unwrap(),
    )]);
    (project, playback)
}

#[test]
fn serial_render_does_not_enter_state_loaned_to_held_workers() {
    let (project, media) = runtime_project(0.0);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();

    rt.hold_worker_pool_for_test(true);
    rt.force_next_worker_pool_miss_for_test();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    assert!(rt.worker_submission_watermark_for_test() > 0);

    let pool = runtime.builtin_processor_pool(&project);
    assert!(pool.offers_builtin(InstanceId::from_uuid(Uuid::from_u128(5))));
    let candidate = compiler
        .compile_reusing(&project, &media, 2, &pool)
        .unwrap();
    let mut offline = [1.0_f32; 128];
    candidate
        .render_offline_block_checked(0, &mut offline)
        .unwrap();
    assert!(
        offline.iter().all(|sample| *sample == 0.0),
        "exclusive StateLease must reject serial processing while old workers own DSP"
    );
    assert_eq!(candidate.render_audit().plugin_fallback_blocks, Some(1));

    rt.hold_worker_pool_for_test(false);
    drop(rt);
    runtime.shutdown().unwrap();
}

#[test]
fn runtime_activation_waits_for_the_last_old_worker_and_stops_resubmission() {
    let (project, media) = runtime_project(0.0);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();

    rt.hold_worker_pool_for_test(true);
    rt.force_next_worker_pool_miss_for_test();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let submission_watermark = rt.worker_submission_watermark_for_test();
    assert!(submission_watermark > 0);

    let reused = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(reused);

    for deferred_count in 1..=4 {
        output.fill(1.0);
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert_eq!(
            rt.worker_submission_watermark_for_test(),
            submission_watermark
        );
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(
            runtime.activation_status(),
            ActivationStatus {
                published_generation: 2,
                callback_active_generation: Some(1),
                quiescing_render_end: Some(64),
                deferred_callbacks: deferred_count,
                deferred_reason: Some(float_engine::ActivationDeferredReason::Busy),
                recreate_required: false,
            }
        );
    }

    rt.hold_worker_pool_for_test(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.active_generation_for_test() != Some(2) && Instant::now() < deadline {
        output.fill(0.0);
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(2));
    let status = runtime.activation_status();
    assert_eq!(status.published_generation, 2);
    assert_eq!(status.callback_active_generation, Some(2));
    assert_eq!(status.quiescing_render_end, None);

    let activated_watermark = rt.worker_submission_watermark_for_test();
    for _ in 0..4 {
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(2));
    }
    assert!(rt.worker_submission_watermark_for_test() >= activated_watermark);

    rt.hold_worker_pool_for_test(true);
    rt.force_next_worker_pool_miss_for_test();
    rt.process(&mut output);
    let second_reused = compiler
        .compile_reusing(
            &project,
            &media,
            3,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(second_reused);
    rt.process(&mut output);
    let second_frozen_end = runtime.activation_status().quiescing_render_end.unwrap();
    assert!(
        second_frozen_end > 64,
        "second drain must use its new submission watermark"
    );
    for _ in 0..4 {
        output.fill(1.0);
        rt.process(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(
            runtime.activation_status().quiescing_render_end,
            Some(second_frozen_end)
        );
        assert_eq!(rt.active_generation_for_test(), Some(2));
    }
    rt.hold_worker_pool_for_test(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.active_generation_for_test() != Some(3) && Instant::now() < deadline {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(3));
    assert_eq!(runtime.activation_status().quiescing_render_end, None);
}

#[test]
fn activation_does_not_replay_previous_generation_worker_fallback() {
    let (project1, media) = runtime_project(0.0);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project1, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();

    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        output.fill(0.0);
        rt.process(&mut output);
        if output.iter().all(|sample| *sample == 0.25) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "generation 1 worker output did not complete before the deadline"
        );
        thread::yield_now();
    }

    let (project2, media2) = runtime_project(-6.0);
    let pool = runtime.builtin_processor_pool(&project1);
    let candidate = compiler
        .compile_reusing(&project2, &media2, 2, &pool)
        .unwrap();
    runtime.publish(candidate);
    runtime.transport().seek(0);

    rt.hold_worker_pool_for_test(true);
    rt.force_next_worker_pool_miss_for_test();
    output.fill(1.0);
    rt.process(&mut output);
    assert_eq!(rt.active_generation_for_test(), Some(2));
    assert!(
        output.iter().all(|sample| *sample == 0.0),
        "generation 2 must not replay generation 1 worker fallback output"
    );

    rt.hold_worker_pool_for_test(false);
    drop(rt);
    runtime.shutdown().unwrap();
}

#[test]
fn seek_does_not_replay_previous_transport_epoch_worker_fallback() {
    let (project, media) = runtime_project(0.0);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();

    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        output.fill(0.0);
        rt.process(&mut output);
        if output.iter().all(|sample| *sample == 0.25) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "generation 1 worker output did not complete before the deadline"
        );
        thread::yield_now();
    }

    runtime.transport().seek(1_000);
    rt.hold_worker_pool_for_test(true);
    rt.force_next_worker_pool_miss_for_test();
    output.fill(1.0);
    rt.process(&mut output);
    assert_eq!(rt.active_generation_for_test(), Some(1));
    assert!(
        output.iter().all(|sample| *sample == 0.0),
        "seek must not replay worker fallback output from the previous transport epoch"
    );

    rt.hold_worker_pool_for_test(false);
    drop(rt);
    runtime.shutdown().unwrap();
}

#[test]
fn activation_waits_for_a_child_holding_the_shared_audio_request() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    runtime.set_activation_helper_timeout(Duration::ZERO);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();

    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !gate.entered() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        gate.entered(),
        "child never acquired the published input and output slots"
    );

    let sequence = rt
        .sandbox_submission_sequence_for_test(InstanceId::from_uuid(Uuid::from_u128(5)))
        .unwrap();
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
    rt.process(&mut output);
    let active_generation = rt.active_generation_for_test();
    let submitted_sequence =
        rt.sandbox_submission_sequence_for_test(InstanceId::from_uuid(Uuid::from_u128(5)));
    assert!(
        active_generation == Some(1) && submitted_sequence == Some(sequence),
        "candidate activated during child-owned request: active_generation={active_generation:?}, submitted_sequence={submitted_sequence:?}, before={sequence}"
    );
    assert_eq!(
        runtime.activation_status().deferred_reason,
        Some(float_engine::ActivationDeferredReason::HelperTimeout)
    );
    let frozen_end = runtime.activation_status().quiescing_render_end.unwrap();
    assert!(
        frozen_end > 0,
        "quiesce watermark must reflect submitted work"
    );
    for _ in 0..12 {
        output.fill(1.0);
        rt.process(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert_eq!(
            runtime.activation_status().quiescing_render_end,
            Some(frozen_end),
            "the render watermark must remain fixed across defer callbacks"
        );
    }

    gate.release();
    let completion_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rt.active_generation_for_test() != Some(2)
        && std::time::Instant::now() < completion_deadline
    {
        output.fill(0.0);
        rt.process(&mut output);
        std::thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(2));
    drop(rt);
    runtime.shutdown().unwrap();
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn seek_before_first_callback_requires_shared_sandbox_recreation() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime.take_rt_processor().unwrap();
    runtime.transport().seek(4_096);
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    assert!(runtime.activation_status().recreate_required);
    drop(rt);
    runtime.shutdown().unwrap();
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn loop_change_before_first_callback_requires_shared_sandbox_recreation() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime.take_rt_processor().unwrap();
    runtime.transport().set_loop(true, 0, 8_192);
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    assert!(runtime.activation_status().recreate_required);
    drop(rt);
    runtime.shutdown().unwrap();
}

#[test]
fn staggered_shared_helpers_activate_once_after_both_frozen_sequences_complete() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    let first = SandboxQuiescenceTestGate::new().unwrap();
    let second = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_paths_for_test(&[
        first.path().to_path_buf(),
        second.path().to_path_buf(),
    ]);
    let _release_first = struct_scope_release::Release(&first);
    let _release_second = struct_scope_release::Release(&second);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    runtime.set_activation_helper_timeout(Duration::from_secs(10));
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(first.entered() && second.entered()) && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(
        first.entered() && second.entered(),
        "both helper tenants must reach their own gates"
    );
    let ids = [
        InstanceId::from_uuid(Uuid::from_u128(5)),
        InstanceId::from_uuid(Uuid::from_u128(6)),
    ];
    let sequences = ids.map(|id| rt.sandbox_submission_sequence_for_test(id).unwrap());
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    for _ in 0..4 {
        rt.process(&mut output);
    }
    assert_eq!(rt.active_generation_for_test(), Some(1));
    first.release();
    let first_completion_deadline = Instant::now() + Duration::from_secs(2);
    while rt.sandbox_activation_quiescent_for_test(ids[0]) != Some(true)
        && Instant::now() < first_completion_deadline
    {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.sandbox_activation_quiescent_for_test(ids[0]), Some(true));
    assert_eq!(
        rt.sandbox_activation_quiescent_for_test(ids[1]),
        Some(false)
    );
    for _ in 0..24 {
        output.fill(1.0);
        rt.process(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert_eq!(
            rt.sandbox_submission_sequence_for_test(ids[1]),
            Some(sequences[1])
        );
        assert_eq!(rt.sandbox_activation_quiescent_for_test(ids[0]), Some(true));
        assert_eq!(
            rt.sandbox_activation_quiescent_for_test(ids[1]),
            Some(false)
        );
    }
    second.release();
    let activation_deadline = Instant::now() + Duration::from_secs(3);
    while rt.active_generation_for_test() != Some(2) && Instant::now() < activation_deadline {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(2));
    for _ in 0..20 {
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(2));
    }
    assert!(runtime.activation_status().deferred_callbacks > 0);
    drop(rt);
    runtime.shutdown().unwrap();
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn activation_defers_after_seek_while_child_is_frozen() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(gate.entered());
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    rt.process(&mut output);
    runtime.transport().seek(4_096);
    let deadline = Instant::now() + Duration::from_secs(2);
    while runtime.activation_status().deferred_reason
        != Some(float_engine::ActivationDeferredReason::RecreateRequired)
        && Instant::now() < deadline
    {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(
        rt.active_generation_for_test(),
        Some(1),
        "seek invalidates frozen helper state"
    );
    assert_eq!(
        runtime.activation_status().deferred_reason,
        Some(float_engine::ActivationDeferredReason::RecreateRequired)
    );
    assert!(runtime.activation_status().recreate_required);
    let replacement = compiler.compile(&project, &media, 3).unwrap();
    runtime.publish(replacement);
    let activation_deadline = Instant::now() + Duration::from_secs(2);
    while rt.active_generation_for_test() != Some(3) && Instant::now() < activation_deadline {
        output.fill(1.0);
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(
        rt.active_generation_for_test(),
        Some(3),
        "an independently recreated helper must activate while the old gated helper remains blocked"
    );
    assert!(gate.entered(), "the old helper gate must remain held");
    assert_eq!(
        runtime.activation_status().deferred_reason,
        None,
        "the independent candidate does not inherit the old helper mismatch"
    );
    assert!(
        gate.entered(),
        "the old helper gate must remain held through activation"
    );
    gate.release();
    drop(rt);
    runtime.shutdown().unwrap();
}

#[test]
fn activation_rejects_completed_stale_stream_receipt_and_accepts_recreated_helper() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(gate.entered());
    let retained = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(retained);
    rt.process(&mut output);
    assert_eq!(
        rt.active_generation_for_test(),
        Some(1),
        "candidate must remain behind the gated child before fault release; status={:?}",
        runtime.activation_status()
    );
    gate.corrupt_next_output_stream_epoch_for_test();
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.activation_status().deferred_reason
        != Some(float_engine::ActivationDeferredReason::RecreateRequired)
        && Instant::now() < deadline
    {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(1));
    assert!(runtime.activation_status().recreate_required);
    assert!(output.iter().all(|sample| *sample == 0.0));
    let recreated = compiler.compile(&project, &media, 3).unwrap();
    runtime.publish(recreated);
    let deadline = Instant::now() + Duration::from_secs(3);
    while rt.active_generation_for_test() != Some(3) && Instant::now() < deadline {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(3));
    drop(rt);
    runtime.shutdown().unwrap();
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn activation_defers_after_loop_change_while_child_is_frozen() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
        gate.path(),
    ));
    let _release = struct_scope_release::Release(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(initial, 16);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(gate.entered());
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    runtime.publish(candidate);
    rt.process(&mut output);
    runtime.transport().set_loop(true, 0, 8_192);
    let deadline = Instant::now() + Duration::from_secs(2);
    while runtime.activation_status().deferred_reason
        != Some(float_engine::ActivationDeferredReason::RecreateRequired)
        && Instant::now() < deadline
    {
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(
        rt.active_generation_for_test(),
        Some(1),
        "loop change invalidates frozen helper state"
    );
    assert_eq!(
        runtime.activation_status().deferred_reason,
        Some(float_engine::ActivationDeferredReason::RecreateRequired)
    );
    assert!(runtime.activation_status().recreate_required);
    let replacement = compiler.compile(&project, &media, 3).unwrap();
    runtime.publish(replacement);
    let activation_deadline = Instant::now() + Duration::from_secs(2);
    while rt.active_generation_for_test() != Some(3) && Instant::now() < activation_deadline {
        output.fill(1.0);
        rt.process(&mut output);
        thread::yield_now();
    }
    assert_eq!(
        rt.active_generation_for_test(),
        Some(3),
        "status={:?}",
        runtime.activation_status()
    );
    assert!(gate.entered());
    gate.release();
    drop(rt);
    runtime.shutdown().unwrap();
}

mod struct_scope_release {
    use float_plugin_sandbox::SandboxQuiescenceTestGate;

    pub struct Release<'a>(pub &'a SandboxQuiescenceTestGate);

    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.release();
            float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
        }
    }
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn completed_child_state_before_first_candidate_observation_rejects_seek_and_loop() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    for relocate_with_seek in [true, false] {
        let gate = SandboxQuiescenceTestGate::new().unwrap();
        float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
            gate.path(),
        ));
        let _release = struct_scope_release::Release(&gate);
        let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
        let compiler = GraphCompiler::new();
        let initial = compiler.compile(&project, &media, 1).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 16);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        let mut output = [0.0_f32; 128];
        rt.process(&mut output);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !gate.entered() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            gate.entered(),
            "child must own its actual Reading/Writing slots"
        );
        let tenant = InstanceId::from_uuid(Uuid::from_u128(5));
        let submitted = rt.sandbox_submission_sequence_for_test(tenant).unwrap();
        assert!(submitted > 0);
        let candidate = compiler
            .compile_reusing(
                &project,
                &media,
                2,
                &runtime.builtin_processor_pool(&project),
            )
            .unwrap();
        runtime.publish(candidate);
        // Relocate AFTER actual old publication, but BEFORE the callback first
        // sees the candidate. A baseline captured only on that callback is stale.
        if relocate_with_seek {
            runtime.transport().seek(4_096);
        } else {
            runtime.transport().set_loop(true, 0, 8_192);
        }
        output.fill(1.0);
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert!(runtime.activation_status().recreate_required);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(
            rt.sandbox_submission_sequence_for_test(tenant),
            Some(submitted)
        );
        gate.release();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rt.sandbox_submission_completed_for_test(tenant) != Some(true)
            && std::time::Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(rt.sandbox_submission_completed_for_test(tenant), Some(true));
        for _ in 0..4 {
            output.fill(1.0);
            rt.process(&mut output);
            assert_eq!(rt.active_generation_for_test(), Some(1));
            let status = runtime.activation_status();
            assert_eq!(status.published_generation, 2);
            assert_eq!(status.callback_active_generation, Some(1));
            assert!(status.recreate_required);
            assert!(output.iter().all(|sample| *sample == 0.0));
            assert_eq!(
                rt.sandbox_submission_sequence_for_test(tenant),
                Some(submitted)
            );
        }
        // Fresh independently compiled state may activate; the old completed
        // receipt never authorizes reuse of the relocated retained instance.
        let independent = compiler.compile(&project, &media, 3).unwrap();
        runtime.publish(independent);
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(3));
        assert!(!runtime.activation_status().recreate_required);
        drop(rt);
        runtime.shutdown().unwrap();
    }
}

/// Raw `try_publish` contract. A Service publication adopts here instead:
/// see `music_vst3_bypass/transport_change.rs`.
#[test]
fn post_render_transport_seek_invalidates_stopped_and_playing_retained_state() {
    let _serial = SANDBOX_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let host = std::env::var("FLOAT_PLUGIN_HOST").expect("built test host path");
    assert!(std::path::Path::new(&host).is_file());
    for playing in [false, true] {
        let gate = SandboxQuiescenceTestGate::new().unwrap();
        float_plugin_sandbox::SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(
            gate.path(),
        ));
        let _release = struct_scope_release::Release(&gate);
        let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
        let compiler = GraphCompiler::new();
        let initial = compiler.compile(&project, &media, 1).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 16);
        let mut rt = runtime.take_rt_processor().unwrap();
        if playing {
            runtime.transport().play();
        }
        rt.seek_after_render_for_test(runtime.transport(), 4_096);
        let mut output = [0.0_f32; 128];
        rt.process(&mut output);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !gate.entered() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(gate.entered(), "child must hold the rendered old request");
        let tenant = InstanceId::from_uuid(Uuid::from_u128(5));
        let submitted = rt.sandbox_submission_sequence_for_test(tenant).unwrap();
        let candidate = compiler
            .compile_reusing(
                &project,
                &media,
                2,
                &runtime.builtin_processor_pool(&project),
            )
            .unwrap();
        runtime.publish(candidate);
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert_eq!(
            rt.sandbox_submission_sequence_for_test(tenant),
            Some(submitted)
        );
        gate.release();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rt.sandbox_submission_completed_for_test(tenant) != Some(true)
            && std::time::Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(rt.sandbox_submission_completed_for_test(tenant), Some(true));
        for _ in 0..4 {
            rt.process(&mut output);
            assert_eq!(rt.active_generation_for_test(), Some(1));
            assert!(runtime.activation_status().recreate_required);
            assert_eq!(
                rt.sandbox_submission_sequence_for_test(tenant),
                Some(submitted)
            );
        }
        let independent = compiler.compile(&project, &media, 3).unwrap();
        runtime.publish(independent);
        rt.process(&mut output);
        assert_eq!(rt.active_generation_for_test(), Some(3));
        assert!(!runtime.activation_status().recreate_required);
        drop(rt);
        runtime.shutdown().unwrap();
    }
}
