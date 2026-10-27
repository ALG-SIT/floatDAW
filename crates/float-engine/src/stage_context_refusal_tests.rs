use super::*;
use float_core::{
    AudioClipContent, Clip, ClipFades, ClipId, Db, EffectInstance, MediaAsset, MediaStorageMode,
    MixerState, PluginBackendKind, PluginBusPort, PluginId, ProjectId, ProjectMeta, SendRoute,
    TempoSegment, Track, TrackMixState,
};
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};

const FRAMES: usize = 128;
const SOURCE: u128 = 0xa1_140;
const SELECTED: u128 = 0xa1_141;
const HELPER: u128 = 0xa1_142;

fn instance(value: u128) -> InstanceId {
    InstanceId::from_uuid(uuid::Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(uuid::Uuid::from_u128(value))
}

fn effect(value: u128) -> EffectInstance {
    EffectInstance::new(
        instance(value),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: CONTEXT_GAIN_TEST_PLUGIN_ID.into(),
        },
        "qualified context gain",
        0,
    )
}

fn fixture(span_count: usize, muted_source: bool) -> (Project, PlaybackMedia, TrackId) {
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xa1_144)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(1_024).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 1_024, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut source = Track::from_parts(
        track_id(SOURCE),
        TrackKind::Audio,
        "Context refusal source",
        vec![clip],
        vec![effect(HELPER)],
        Vec::new(),
        TrackMixState::default(),
    );
    source.set_mute(muted_source);
    let selected = Track::from_parts(
        track_id(SELECTED),
        TrackKind::Bus,
        "Context refusal tap",
        Vec::new(),
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let route = SendRoute {
        source: track_id(SOURCE),
        destination: track_id(SELECTED),
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: Some(PluginBusPort {
            instance: instance(HELPER),
            bus: 0,
        }),
        destination_input: None,
    };
    let tempo_map = if span_count == 0 {
        TempoMap::constant(48_000, 120.0).unwrap()
    } else {
        let mut segments =
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()];
        let mut tick = 20_480_i64;
        for n in 0..span_count {
            if n > 0 {
                tick += ((120.0 + n as f64) * TICKS_PER_QUARTER as f64 / (48_000.0 * 60.0)).round()
                    as i64;
            }
            segments.push(
                TempoSegment::new(
                    BeatTick::new(tick).unwrap(),
                    SampleTime::new(512 + n as i64).unwrap(),
                    121.0 + n as f64,
                )
                .unwrap(),
            );
        }
        TempoMap::new(48_000, segments).unwrap()
    };
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa1_110)),
            48_000,
            tempo_map,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![source, selected],
        MixerState::with_sends(None, vec![route]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/context-refusal.wav",
            "context-refusal-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let samples = (0..1_024)
        .map(|n| 0.1 + (n % 31) as f32 * 0.001)
        .collect::<Vec<_>>();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 1, 48_000).unwrap(),
    )]);
    (project, media, track_id(SELECTED))
}

fn compile(project: &Project, media: &PlaybackMedia) -> CompiledGraph {
    let graph = GraphCompiler::new().compile(project, media, 1).unwrap();
    assert!(
        graph.warnings().is_empty(),
        "same-worktree qualified context-gain helper must load without degradation: {:?}",
        graph.warnings()
    );
    let qualified = graph
        .tracks
        .iter()
        .flat_map(|track| &track.processors)
        .find(|processor| processor.instance_id == instance(HELPER))
        .and_then(|processor| match &processor.processor {
            CompiledProcessorKind::SandboxGain(chain) => Some(chain),
            _ => None,
        })
        .expect("fixture must compile the real qualified context-gain helper");
    let qualification = qualified.subspan_qualification();
    assert!(qualification.strict_context && qualification.variable_frames);
    assert_eq!(
        qualification.prepared_frames,
        u32::try_from(FRAMES).expect("prepared frame count fits u32")
    );
    graph.start_processing();
    graph
}

struct QuiescenceGateReset;

impl Drop for QuiescenceGateReset {
    fn drop(&mut self) {
        SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    }
}

struct QuiescenceGateRelease<'a>(&'a SandboxQuiescenceTestGate);

impl Drop for QuiescenceGateRelease<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn quiescence_fixture() -> (Project, PlaybackMedia, TrackId) {
    let (mut project, media, selected) = fixture(17, false);
    let source = project
        .tracks_mut()
        .iter_mut()
        .find(|track| track.id() == track_id(SOURCE))
        .unwrap();
    let mut chain = source.chain().to_vec();
    chain[0] = EffectInstance::new(
        instance(HELPER),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-quiescence-test".into(),
        },
        "held quiescence helper",
        0,
    );
    *source = Track::from_parts(
        source.id(),
        TrackKind::Audio,
        "Context refusal source",
        source.clips().to_vec(),
        chain,
        source.automation().to_vec(),
        TrackMixState::default(),
    );
    (project, media, selected)
}

fn context() -> TransportRenderContext {
    TransportRenderContext {
        playing: true,
        recording: false,
        loop_enabled: false,
        loop_start: 0,
        loop_end: 0,
        timeline_epoch: 0,
        transport_epoch: 0,
    }
}

fn warm_tap(graph: &CompiledGraph, target: usize) {
    for block in 0..4 {
        let mut output = [0.0; FRAMES * 2];
        graph
            .render_offline_block_checked_with_target(
                block * FRAMES as u64,
                &mut output,
                Some(target),
            )
            .unwrap();
        if block == 3 {
            assert_finite_nonzero(&output);
        }
    }
}

fn assert_finite_nonzero(output: &[f32]) {
    assert!(output.iter().all(|sample| sample.is_finite()));
    assert!(
        output.iter().any(|sample| sample.abs() > 1.0e-6),
        "healthy fixture output must be finite and nonzero"
    );
}

#[cfg(feature = "test-clap-lifecycle")]
#[path = "stage_context_refusal_recovery_event_tests.rs"]
mod recovery_event_tests;

#[test]
fn qualified_context_gain_16_spans_remain_audible() {
    let (project, media, selected) = fixture(16, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);

    let (_, mut events) = crate::event::event_queue(16);
    let mut output = [0.0; FRAMES * 2];
    let result =
        graph.render_block_impl(512, &mut output, Some(&mut events), context(), Some(target));
    let (_, count) = graph
        .staged_transport_subspans(512, FRAMES, 0, context())
        .unwrap();
    graph.stop_processing();
    assert_eq!(count, 16);
    assert_eq!(result, None);
    assert_finite_nonzero(&output);
}

#[test]
fn qualified_context_gain_17_span_refusal_clears_raw_tap_and_main_output() {
    for target_tap in [true, false] {
        let (project, media, selected) = fixture(17, false);
        let graph = compile(&project, &media);
        let target = target_tap.then(|| graph.output_index_for_track(selected).unwrap());
        if let Some(target) = target {
            warm_tap(&graph, target);
        } else {
            for block in 0..4 {
                let mut warm = [0.0; FRAMES * 2];
                graph
                    .render_offline_block_checked(block * FRAMES as u64, &mut warm)
                    .unwrap();
                if block == 3 {
                    assert_finite_nonzero(&warm);
                }
            }
        }
        let (_, mut events) = crate::event::event_queue(16);
        let mut output = [0.0; FRAMES * 2];
        let result =
            graph.render_block_impl(512, &mut output, Some(&mut events), context(), target);
        graph.stop_processing();
        assert!(
            graph
                .staged_transport_subspans(512, FRAMES, 0, context())
                .is_none(),
            "17 distinct spans exceed the fixed transport context capacity"
        );
        assert_eq!(
            result,
            Some(GraphRenderFailure::Processor(instance(HELPER)))
        );
        assert!(output.iter().all(|sample| *sample == 0.0));
    }
}

#[test]
fn qualified_context_refusal_keeps_independent_send_audible() {
    let (project, media, selected) = fixture(17, false);
    let healthy = track_id(0xa1_143);
    let healthy_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let healthy_clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xa1_145)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(1_024).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(healthy_media, SampleTime::ZERO, 1_024, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let healthy_track = Track::from_parts(
        healthy,
        TrackKind::Audio,
        "Independent healthy route",
        vec![healthy_clip],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let healthy_send = SendRoute {
        source: healthy,
        destination: selected,
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };
    let mut tracks = project.tracks().to_vec();
    tracks.push(healthy_track);
    let mut sends = project.mixer().sends().to_vec();
    sends.push(healthy_send);
    let project = Project::new(
        project.meta().clone(),
        tracks,
        MixerState::with_sends(project.mixer().master_track(), sends),
        project.pool().to_vec(),
    )
    .unwrap();
    let graph = compile(&project, &media);
    let healthy_source_index = graph
        .tracks
        .iter()
        .position(|track| track.id == healthy)
        .expect("compiled healthy source track");
    let healthy_destination_index = graph
        .tracks
        .iter()
        .position(|track| track.id == selected)
        .expect("compiled selected destination track");
    let healthy_send = graph
        .sends
        .iter()
        .find(|send| {
            send.source == healthy_source_index && send.destination == healthy_destination_index
        })
        .expect("compiled independent healthy send");
    let send_delay = i64::from(healthy_send.delay.delay());
    let source_content_lag = i64::from(
        graph.tracks[healthy_source_index]
            .input_lag
            .load(Ordering::Acquire),
    );
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let mut output = [0.0; FRAMES * 2];
    let (_, mut events) = crate::event::event_queue(16);
    let result =
        graph.render_block_impl(512, &mut output, Some(&mut events), context(), Some(target));
    graph.stop_processing();
    assert_eq!(
        result,
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    for frame in 0..FRAMES {
        let source_sample = i64::try_from(512 + frame).unwrap() - send_delay - source_content_lag;
        let source = if (0..1_024).contains(&source_sample) {
            0.1_f32 + (source_sample as usize % 31) as f32 * 0.001_f32
        } else {
            0.0
        };
        assert_eq!(output[frame * 2].to_bits(), source.to_bits());
        assert_eq!(output[frame * 2 + 1].to_bits(), source.to_bits());
    }
}

#[test]
fn qualified_context_gain_checked_offline_refusal_returns_error_and_zeros_output() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let mut output = [0.75; FRAMES * 2];
    let result = graph.render_offline_block_checked_with_target(512, &mut output, Some(target));
    graph.stop_processing();
    assert_eq!(result, Err(GraphRenderFailure::Processor(instance(HELPER))));
    assert!(output.iter().all(|sample| *sample == 0.0));
}

#[test]
fn qualified_context_refusal_rebases_then_recovers_with_a_different_frame_count() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let chain = graph
        .native_plugin_editor(instance(HELPER))
        .expect("compiled helper editor handle")
        .chain;

    // Observe actual helper completion outside the render path. The completed
    // receipt remains pending until a later normal graph callback adopts it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while graph.sandbox_submission_completed_for_test(instance(HELPER)) != Some(true) {
        assert!(
            std::time::Instant::now() < deadline,
            "helper did not complete warm input"
        );
        std::thread::yield_now();
    }
    let before = chain
        .prepare_block_context(FRAMES, 0, 0, 0)
        .expect("prepared helper cursor before refusal");
    assert_eq!(before.render_start, 512);
    let submitted_before_refusal = graph
        .sandbox_submission_sequence_for_test(instance(HELPER))
        .expect("fixture helper sequence");

    let rejected_frames = 64;
    let mut rejected = vec![0.0; rejected_frames * 2];
    let (_, mut events) = crate::event::event_queue(16);
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            512,
            &mut rejected,
            Some(&mut events),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        result,
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert!(rejected.iter().all(|sample| *sample == 0.0));
    assert_eq!(
        graph.sandbox_submission_sequence_for_test(instance(HELPER)),
        Some(submitted_before_refusal),
        "refusing an interval must not publish a helper input packet"
    );
    let after = chain
        .prepare_block_context(FRAMES, 0, 0, 0)
        .expect("prepared helper cursor after refusal");
    assert_eq!(
        after.render_start, 576,
        "rejected frames advance the cursor"
    );

    // Let the autonomous broker finish its bounded drain and child handshake
    // outside the callback. The test observes the real race outcome instead
    // of requiring the next callback to arrive before the ACK.
    let recovery_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !chain.recovery_ready() {
        assert!(
            std::time::Instant::now() < recovery_deadline,
            "broker did not acknowledge continuity recovery"
        );
        std::thread::yield_now();
    }
    assert_eq!(
        graph.sandbox_submission_sequence_for_test(instance(HELPER)),
        Some(submitted_before_refusal)
    );

    for (timeline_start, frames) in [(576, 96), (672, 96), (768, 96)] {
        let mut output = vec![0.0; frames * 2];
        let (_, mut events) = crate::event::event_queue(16);
        assert_no_alloc::reset_violation_count();
        let result = assert_no_alloc::assert_no_alloc(|| {
            graph.render_block_impl(
                timeline_start,
                &mut output,
                Some(&mut events),
                context(),
                Some(target),
            )
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(result, None);
        for frame in 0..frames {
            let render_frame = timeline_start + frame as u64;
            let expected = if render_frame < 704 {
                0.0
            } else {
                let input_index = (render_frame - 128) as usize;
                let source = 0.1_f32 + (input_index % 31) as f32 * 0.001_f32;
                source * (137.0_f64 / 120.0) as f32
            };
            for channel in 0..2 {
                assert_eq!(
                    output[frame * 2 + channel].to_bits(),
                    expected.to_bits(),
                    "timeline {render_frame}, channel {channel}"
                );
            }
        }
        // Let each published helper input finish before issuing the next one;
        // this wait stays outside the real render callback.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !chain.input_submission_completed_for_test() {
            assert!(
                std::time::Instant::now() < deadline,
                "helper input did not complete"
            );
            std::thread::yield_now();
        }
    }
}

#[test]
fn qualified_context_refusal_discards_an_unreturned_real_child_output() {
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    // Only serialize the process-global test gate configuration/compilation seam.
    let gate_config = QUIESCENCE_FIXTURE_COMPILATION
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let reset = QuiescenceGateReset;
    let (project, media, selected) = quiescence_fixture();
    let graph = compile(&project, &media);
    SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    drop(reset);
    drop(gate_config);
    let _release_on_drop = QuiescenceGateRelease(&gate);
    let target = graph.output_index_for_track(selected).unwrap();
    let chain = graph
        .native_plugin_editor(instance(HELPER))
        .expect("compiled helper editor handle")
        .chain;

    let mut priming = [0.0; FRAMES * 2];
    let (_, mut events) = crate::event::event_queue(16);
    let _ = graph.render_block_impl(
        384,
        &mut priming,
        Some(&mut events),
        context(),
        Some(target),
    );
    assert!(priming.iter().all(|sample| *sample == 0.0));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !gate.entered() {
        assert!(
            std::time::Instant::now() < deadline,
            "real child did not reach closed gate"
        );
        std::thread::yield_now();
    }
    assert!(
        !chain.input_submission_completed_for_test(),
        "the child owns the held input and has not returned it"
    );
    let submitted = graph
        .sandbox_submission_sequence_for_test(instance(HELPER))
        .expect("submitted input sequence");
    assert_eq!(
        chain
            .prepare_block_context(FRAMES, 0, 0, 0)
            .unwrap()
            .render_start,
        128
    );

    let mut rejected = vec![0.0; 64 * 2];
    let (_, mut events) = crate::event::event_queue(16);
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            512,
            &mut rejected,
            Some(&mut events),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        result,
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert!(rejected.iter().all(|sample| *sample == 0.0));
    assert_eq!(
        graph.sandbox_submission_sequence_for_test(instance(HELPER)),
        Some(submitted)
    );
    assert!(!chain.input_submission_completed_for_test());
    assert_eq!(
        chain
            .prepare_block_context(FRAMES, 0, 0, 0)
            .unwrap()
            .render_start,
        192
    );

    gate.release();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !chain.input_submission_completed_for_test() {
        assert!(
            std::time::Instant::now() < deadline,
            "released child input did not complete"
        );
        std::thread::yield_now();
    }
    let recovery_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !chain.recovery_ready() {
        assert!(
            std::time::Instant::now() < recovery_deadline,
            "broker did not acknowledge after releasing the child ownership barrier"
        );
        std::thread::yield_now();
    }
    assert_eq!(chain.recovery_watermark_for_test(), submitted);
    for (timeline_start, frames) in [(576_u64, 96_usize), (672, 96), (768, 96)] {
        let mut output = vec![0.0; frames * 2];
        let (_, mut events) = crate::event::event_queue(16);
        assert_no_alloc::reset_violation_count();
        let result = assert_no_alloc::assert_no_alloc(|| {
            graph.render_block_impl(
                timeline_start,
                &mut output,
                Some(&mut events),
                context(),
                Some(target),
            )
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(result, None);
        for frame in 0..frames {
            let rendered = timeline_start + frame as u64;
            let expected = if rendered < 704 {
                0.0
            } else {
                let source_index = (rendered - 128) as usize;
                0.1_f32 + (source_index % 31) as f32 * 0.001_f32
            };
            assert_eq!(
                output[frame * 2].to_bits(),
                expected.to_bits(),
                "timeline {rendered} left"
            );
            assert_eq!(
                output[frame * 2 + 1].to_bits(),
                expected.to_bits(),
                "timeline {rendered} right"
            );
        }
        if timeline_start < 768 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !chain.input_submission_completed_for_test() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "helper input did not complete"
                );
                std::thread::yield_now();
            }
        }
    }
    graph.stop_processing();
}

#[test]
fn qualified_context_gain_rt_callback_refusal_zeros_warm_stage_tap() {
    let (project, media, _) = fixture(17, true);
    let graph = compile(&project, &media);
    let mut runtime = crate::PlaybackRuntime::new(graph, 16);
    let mut processor = runtime.take_rt_processor().expect("RT processor");
    assert!(runtime.transport().play());
    let mut output = [0.0; FRAMES * 2];
    for _ in 0..4 {
        processor.process(&mut output);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_finite_nonzero(&output);
    processor.process(&mut output);
    assert!(output.iter().all(|sample| *sample == 0.0));
}
