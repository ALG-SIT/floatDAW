//! Scheduling/serial equivalence in the same f32 DSP family, not independent EQ accuracy.
//! Production scheduling acceptance is isolated from state lease stress tests.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, CommandBus,
    Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    EngineService, SchedulingLevel, SchedulingReason, WorkerPoolConfig, WorkerPoolConstruction,
};
use float_media::MediaBuffer;
use float_plugin::RtPluginProcessor;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn fixture() -> (Project, HashMap<MediaId, MediaBuffer>) {
    let media_id = MediaId::from_uuid(Uuid::from_u128(0x5101));
    let track_id = TrackId::from_uuid(Uuid::from_u128(0x5102));
    let effect_id = InstanceId::from_uuid(Uuid::from_u128(0x5103));
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0x5104)),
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
    let mut eq = EffectInstance::new(
        effect_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".into(),
        },
        "stateful EQ",
        0,
    );
    eq.set_param("low_gain_db".into(), -18.0);
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "sine input",
        vec![clip],
        vec![eq],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(0x5105)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "audio.wav",
            "fixture",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..48_000)
        .flat_map(|i| {
            let sample = (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.3;
            [sample, sample]
        })
        .collect();
    let media = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source), 2, 48_000).unwrap(),
    )]);
    (project, media)
}

fn wait_report(
    diagnostics: &float_engine::SchedulingDiagnostics,
) -> float_engine::SchedulingReport {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(report) = diagnostics.worker_report(0) {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "worker scheduling startup report missing"
        );
        thread::yield_now();
    }
}

#[test]
fn service_requested_scheduling_reaches_runtime_and_actual_rt_callback() {
    #[cfg(target_os = "macos")]
    let main_qos_before = float_plugin_sandbox::read_macos_thread_qos().unwrap();
    let (project, media) = fixture();
    // Copy immutable fixture input before handing media to the real service. No resampling:
    // project, source and serial DSP are 48 kHz; clip fades/stretch and mixer are unity.
    let source_media = media.values().next().unwrap();
    assert_eq!(source_media.sample_rate(), 48_000);
    assert_eq!(source_media.channels(), 2);
    let source = source_media.samples().to_vec();
    let mut service = EngineService::new(CommandBus::new(project), media, 128).unwrap();
    let rt = service
        .take_rt_processor_with_worker_pool(
            WorkerPoolConfig::new(2, 128, 8, 1_000_000)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        )
        .unwrap();
    assert_eq!(
        service.worker_pool_construction(),
        WorkerPoolConstruction::Accepted
    );
    let diagnostics = service.worker_scheduling_diagnostics().unwrap();
    service.transport().play();
    let mut rt = rt;
    let mut out = [0.0_f32; 128];
    let startup = wait_report(&diagnostics);
    assert_eq!(
        startup.requested,
        Some(SchedulingLevel::MacOsUserInteractive)
    );
    assert_ne!(startup.reason, SchedulingReason::NotRequested);
    eprintln!("worker_scheduling_startup={startup:?}");
    // Separate constructors own separate coefficient/state banks; neither oracle uses
    // GraphCompiler, a worker output, or the runtime's mutable sample buffers.
    let parameters = BTreeMap::from([("low_gain_db".into(), -18.0)]);
    let reference = RtPluginProcessor::builtin("float.eq", 48_000, &parameters, 0).unwrap();
    let restarted = RtPluginProcessor::builtin("float.eq", 48_000, &parameters, 0).unwrap();
    assert_no_alloc::reset_violation_count();
    for block in 0..17 {
        let mut expected: [f32; 128] = source[block * 128..(block + 1) * 128].try_into().unwrap();
        for [left, right] in expected.as_chunks_mut::<2>().0 {
            reference.process_frame(left, right);
        }
        if block == 16 {
            // Same post-warm input, but a genuinely fresh history: this must differ
            // at the stateful boundary, not merely be nonzero or an invalid sentinel.
            let mut restarted_expected: [f32; 128] =
                source[block * 128..(block + 1) * 128].try_into().unwrap();
            for [left, right] in restarted_expected.as_chunks_mut::<2>().0 {
                restarted.process_frame(left, right);
            }
            assert_ne!(
                expected.map(f32::to_bits),
                restarted_expected.map(f32::to_bits),
                "fresh EQ history must differ on identical post-warm input"
            );
            eprintln!("fresh_state_positive_control_block={block} differs=true");
        }
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut out));
        assert!(out.iter().all(|x| x.is_finite()), "block {block} nonfinite");
        assert!(out.iter().any(|x| *x != 0.0), "block {block} has no signal");
        assert_eq!(rt.xrun_count(), 0, "block {block} missed its deadline");
        assert_eq!(
            out.map(f32::to_bits),
            expected.map(f32::to_bits),
            "block {block}: every stereo sample must match the independent serial DSP"
        );
        eprintln!("serial_equivalence_block={block} stereo_frames=64 sample_bits=128 matched=true");
    }
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "RT callback allocated or freed"
    );
    let watermark = rt.worker_submission_watermark_for_test();
    assert!(watermark > 0);
    eprintln!(
        "serial_equivalence_blocks=17 worker_watermark={watermark} xruns=0 alloc_free_violations=0"
    );
    drop(rt);
    service.shutdown().unwrap();
    let terminal = diagnostics
        .worker_report(0)
        .expect("terminal worker report retained");
    eprintln!("worker_scheduling_terminal={terminal:?}");
    assert_ne!(
        terminal.restoration,
        float_engine::RestorationStatus::Pending
    );
    #[cfg(target_os = "macos")]
    {
        let main_qos_after = float_plugin_sandbox::read_macos_thread_qos().unwrap();
        assert_eq!(
            main_qos_after, main_qos_before,
            "worker request changed main QoS"
        );
        eprintln!("main_thread_qos_before={main_qos_before:?} after={main_qos_after:?}");
        assert_eq!(
            startup.reason,
            SchedulingReason::Applied,
            "native macOS scheduling must apply"
        );
        assert_eq!(
            startup.api_invocation,
            float_engine::ApiInvocationStatus::ReadbackConfirmed
        );
        assert_eq!(
            terminal.restoration,
            float_engine::RestorationStatus::Restored
        );
        assert_eq!(
            startup.effective,
            Some(SchedulingLevel::MacOsUserInteractive)
        );
        assert_eq!(startup.native_error, None);
        assert_eq!(
            terminal.requested,
            Some(SchedulingLevel::MacOsUserInteractive)
        );
        assert_eq!(
            terminal.api_invocation,
            float_engine::ApiInvocationStatus::ReadbackConfirmed
        );
        assert_eq!(terminal.effective, None);
        assert_eq!(terminal.native_error, None);
        assert_eq!(terminal.restoration_error, None);
    }
    #[cfg(not(target_os = "macos"))]
    assert_eq!(startup.reason, SchedulingReason::ProviderUnavailable);
}

#[test]
fn rejected_worker_pool_has_no_fabricated_scheduling_diagnostics() {
    let (project, media) = fixture();
    let mut service = EngineService::new(CommandBus::new(project), media, 128).unwrap();
    let rt = service
        .take_rt_processor_with_worker_pool(
            WorkerPoolConfig::new(0, 128, 8, 1_000_000)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        )
        .unwrap();
    assert_eq!(
        service.worker_pool_construction(),
        WorkerPoolConstruction::Rejected
    );
    assert!(service.worker_scheduling_diagnostics().is_none());
    drop(rt);
    service.shutdown().unwrap();
}
