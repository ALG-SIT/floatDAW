use super::*;

use crate::event::{AutomationWrite, BlockEvent, RtEvent, RtPluginParameter};
use float_core::{
    AudioClipContent, Clip, ClipFades, ClipId, Db, EffectInstance, MediaAsset, MediaStorageMode,
    MixerState, PluginBackendKind, PluginBusPort, PluginId, ProjectId, ProjectMeta, SendRoute,
    TempoSegment, Track, TrackMixState,
};
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};
use std::io::{Seek, SeekFrom, Write};

const FRAMES: usize = 128;
const SOURCE: u128 = 0xb2_140;
const SELECTED: u128 = 0xb2_141;
const HELPER_A: u128 = 0xb2_142;
const HELPER_B: u128 = 0xb2_143;
const HEALTHY: u128 = 0xb2_145;

struct GateReset;

impl Drop for GateReset {
    fn drop(&mut self) {
        SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    }
}

struct GateRelease<'a>(&'a SandboxQuiescenceTestGate);

impl Drop for GateRelease<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn instance(value: u128) -> InstanceId {
    InstanceId::from_uuid(uuid::Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(uuid::Uuid::from_u128(value))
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

fn wait_until(description: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "{description}");
        std::thread::yield_now();
    }
}

fn render(
    graph: &CompiledGraph,
    target: usize,
    start: u64,
    events: &mut crate::event::RtEventReceiver,
) -> Vec<f32> {
    let mut output = vec![0.0; FRAMES * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(start, &mut output, Some(events), context(), Some(target))
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(result, None, "ordinary callback at {start}");
    output
}

fn render_frames(
    graph: &CompiledGraph,
    target: usize,
    start: u64,
    frames: usize,
    events: &mut crate::event::RtEventReceiver,
) -> Vec<f32> {
    let mut output = vec![0.0; frames * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(start, &mut output, Some(events), context(), Some(target))
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(result, None, "ordinary callback at {start}");
    output
}

fn fixture() -> (Project, PlaybackMedia) {
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xb2_100));
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xb2_144)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(4_096).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 4_096, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let a = EffectInstance::new(
        instance(HELPER_A),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-quiescence-test".into(),
        },
        "dependent stage A held tenant",
        0,
    );
    let b = EffectInstance::new(
        instance(HELPER_B),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: CONTEXT_GAIN_TEST_PLUGIN_ID.into(),
        },
        "dependent stage B context gain tenant",
        0,
    );
    // B's non-unity value is also applied by a real graph event during warmup.
    let source = Track::from_parts(
        track_id(SOURCE),
        TrackKind::Audio,
        "A then B",
        vec![clip],
        vec![a, b],
        Vec::new(),
        TrackMixState::default(),
    );
    let selected = Track::from_parts(
        track_id(SELECTED),
        TrackKind::Bus,
        "B output tap",
        Vec::new(),
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let healthy_clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xb2_146)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(4_096).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 4_096, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let healthy = Track::from_parts(
        track_id(HEALTHY),
        TrackKind::Audio,
        "Independent healthy send",
        vec![healthy_clip],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let staged_route = SendRoute {
        source: track_id(SOURCE),
        destination: track_id(SELECTED),
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: Some(PluginBusPort {
            instance: instance(HELPER_B),
            bus: 0,
        }),
        destination_input: None,
    };
    let healthy_route = SendRoute {
        source: track_id(HEALTHY),
        destination: track_id(SELECTED),
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };
    let mut segments = vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap()];
    let mut tick = 20_480_i64;
    for n in 0..17 {
        if n > 0 {
            tick +=
                ((120.0 + n as f64) * TICKS_PER_QUARTER as f64 / (48_000.0 * 60.0)).round() as i64;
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
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xb2_110)),
            48_000,
            TempoMap::new(48_000, segments).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![source, selected, healthy],
        MixerState::with_sends(None, vec![staged_route, healthy_route]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/context-refusal-b.wav",
            "context-refusal-dependent-b-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let samples = (0..4_096)
        .map(|n| 0.1 + (n % 31) as f32 * 0.001)
        .collect::<Vec<_>>();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 1, 48_000).unwrap(),
    )]);
    (project, media)
}

fn compiled(project: &Project, media: &PlaybackMedia) -> CompiledGraph {
    let graph = GraphCompiler::new().compile(project, media, 1).unwrap();
    assert!(
        graph.warnings().is_empty(),
        "two real context-gain stages must compile: {:?}",
        graph.warnings()
    );
    for id in [HELPER_A, HELPER_B] {
        let chain = graph
            .native_plugin_editor(instance(id))
            .expect("compiled sandbox stage")
            .chain;
        assert!(chain.subspan_qualification().strict_context);
        assert_eq!(chain.subspan_qualification().prepared_frames, FRAMES as u32);
    }
    graph.start_processing();
    graph
}

fn wait_completed(graph: &CompiledGraph, id: u128) {
    wait_until("stage input did not complete", || {
        graph.sandbox_submission_completed_for_test(instance(id)) == Some(true)
    });
}

fn check_healthy_send(graph: &CompiledGraph, output: &[f32], timeline_start: u64, frames: usize) {
    let source = graph
        .tracks
        .iter()
        .position(|track| track.id == track_id(HEALTHY))
        .unwrap();
    let destination = graph
        .tracks
        .iter()
        .position(|track| track.id == track_id(SELECTED))
        .unwrap();
    let send = graph
        .sends
        .iter()
        .find(|send| send.source == source && send.destination == destination)
        .unwrap();
    let delay = i64::from(send.delay.delay());
    let content_lag = i64::from(graph.tracks[source].input_lag.load(Ordering::Acquire));
    for frame in 0..frames {
        let source_sample =
            i64::try_from(timeline_start + frame as u64).unwrap() - delay - content_lag;
        let expected = if (0..4_096).contains(&source_sample) {
            0.1_f32 + (source_sample as usize % 31) as f32 * 0.001_f32
        } else {
            0.0
        };
        assert!(output[frame * 2].is_finite() && output[frame * 2 + 1].is_finite());
        assert_eq!(
            output[frame * 2].to_bits(),
            expected.to_bits(),
            "independent healthy send at timeline {}: expected {expected}, got L={}",
            timeline_start + frame as u64,
            output[frame * 2]
        );
        assert_eq!(
            output[frame * 2 + 1].to_bits(),
            expected.to_bits(),
            "independent healthy send at timeline {}: expected {expected}, got R={}",
            timeline_start + frame as u64,
            output[frame * 2 + 1]
        );
    }
}

fn assert_exact_mix(graph: &CompiledGraph, output: &[f32], timeline_start: u64, frames: usize) {
    let source = graph
        .tracks
        .iter()
        .position(|track| track.id == track_id(SOURCE))
        .unwrap();
    let healthy = graph
        .tracks
        .iter()
        .position(|track| track.id == track_id(HEALTHY))
        .unwrap();
    let destination = graph
        .tracks
        .iter()
        .position(|track| track.id == track_id(SELECTED))
        .unwrap();
    let main_route = graph
        .port_routes
        .iter()
        .find(|route| {
            route.source_track == source
                && route.destination_track == destination
                && matches!(route.source, RouteSource::Stage { processor, .. }
                if graph.tracks[source].processors[processor].instance_id == instance(HELPER_B))
        })
        .expect("compiled route from B output bus to selected tap");
    let staged_latency = [HELPER_A, HELPER_B]
        .into_iter()
        .map(|id| {
            graph.tracks[source]
                .processors
                .iter()
                .find(|processor| processor.instance_id == instance(id))
                .expect("compiled dependent stage")
                .latency_samples()
        })
        .sum::<u32>() as i64;
    let source_lag = i64::from(graph.tracks[source].input_lag.load(Ordering::Acquire));
    let route_latency = i64::from(main_route.delay.delay());
    let healthy_send = graph
        .sends
        .iter()
        .find(|send| send.source == healthy && send.destination == destination)
        .expect("compiled independent healthy send");
    let healthy_delay = i64::from(healthy_send.delay.delay());
    let healthy_lag = i64::from(graph.tracks[healthy].input_lag.load(Ordering::Acquire));
    for frame in 0..frames {
        let timeline = timeline_start + frame as u64;
        let main_sample =
            i64::try_from(timeline).unwrap() - staged_latency - source_lag - route_latency;
        let source_value = if (0..4_096).contains(&main_sample) {
            0.1_f32 + (main_sample as usize % 31) as f32 * 0.001_f32
        } else {
            0.0
        };
        let b_context_sample = main_sample
            + i64::from(
                graph.tracks[source]
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == instance(HELPER_B))
                    .unwrap()
                    .latency_samples(),
            );
        let context_gain = if b_context_sample >= 528 {
            (137.0_f64 / 120.0) as f32
        } else {
            1.0
        };
        let healthy_sample = i64::try_from(timeline).unwrap() - healthy_delay - healthy_lag;
        let healthy_value = if (0..4_096).contains(&healthy_sample) {
            0.1_f32 + (healthy_sample as usize % 31) as f32 * 0.001_f32
        } else {
            0.0
        };
        let expected = healthy_value + source_value * 0.5_f32 * context_gain;
        for channel in 0..2 {
            assert_eq!(
                output[frame * 2 + channel].to_bits(),
                expected.to_bits(),
                "timeline {timeline}, channel {channel}, source index {main_sample}, A+B latency {staged_latency}, route delay {route_latency}"
            );
        }
    }
}

fn arm_gate_for_next_a_job(gate: &SandboxQuiescenceTestGate) {
    // This file is the private child barrier control word, not audio, a header,
    // publication state, or a production transport. Reset it outside callbacks.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(gate.path())
        .unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(&0u32.to_ne_bytes()).unwrap();
    file.flush().unwrap();
}

#[test]
fn dependent_stage_b_recovery_stays_armed_while_a_owns_an_unreturned_job() {
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    gate.release();
    // Only serialize the process-global test gate configuration/compilation seam.
    let gate_config = QUIESCENCE_FIXTURE_COMPILATION
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let reset = GateReset;
    let (project, media) = fixture();
    let graph = compiled(&project, &media);
    SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    drop(reset);
    drop(gate_config);
    let _release_on_drop = GateRelease(&gate);
    let target = graph.output_index_for_track(track_id(SELECTED)).unwrap();
    let a = graph
        .native_plugin_editor(instance(HELPER_A))
        .unwrap()
        .chain;
    let b = graph
        .native_plugin_editor(instance(HELPER_B))
        .unwrap()
        .chain;
    let (mut sender, mut receiver) = crate::event::event_queue(8);
    sender
        .send(
            FRAMES as u32,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance: instance(HELPER_B),
                    parameter: RtPluginParameter::Vst3ParamId(0),
                    value: 0.5,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .expect("queue actual B gain event");

    for start in [0, 128, 256] {
        let output = render(&graph, target, start, &mut receiver);
        assert_exact_mix(&graph, &output, start, FRAMES);
        wait_completed(&graph, HELPER_A);
        wait_completed(&graph, HELPER_B);
    }
    assert_eq!(
        graph.sandbox_submission_sequence_for_test(instance(HELPER_A)),
        Some(3)
    );
    assert_eq!(
        graph.sandbox_submission_sequence_for_test(instance(HELPER_B)),
        Some(3)
    );

    arm_gate_for_next_a_job(&gate);
    let output = render(&graph, target, 384, &mut receiver);
    assert_exact_mix(&graph, &output, 384, FRAMES);
    wait_until("A did not reach its real child gate", || gate.entered());
    assert_eq!(
        graph.sandbox_submission_completed_for_test(instance(HELPER_A)),
        Some(false)
    );
    wait_completed(&graph, HELPER_B);
    assert_eq!(
        graph.sandbox_submission_completed_for_test(instance(HELPER_B)),
        Some(true)
    );

    let mut rejected = vec![0.0; 64 * 2];
    assert_no_alloc::reset_violation_count();
    let refusal_result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            512,
            &mut rejected,
            Some(&mut receiver),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        refusal_result,
        Some(GraphRenderFailure::Processor(instance(HELPER_A)))
    );
    check_healthy_send(&graph, &rejected, 512, 64);
    wait_until("independent B broker did not arm", || b.recovery_ready());
    assert!(b.recovery_admits_submission());

    for start in [576, 608, 640] {
        let mut output = vec![0.0; 32 * 2];
        assert_no_alloc::reset_violation_count();
        let result = assert_no_alloc::assert_no_alloc(|| {
            graph.render_block_impl(
                start,
                &mut output,
                Some(&mut receiver),
                context(),
                Some(target),
            )
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        check_healthy_send(&graph, &output, start, 32);
        assert_eq!(
            result,
            Some(GraphRenderFailure::Processor(instance(HELPER_A)))
        );
        assert!(
            b.recovery_ready(),
            "B must remain armed through A's pending callback at {start}"
        );
        assert!(
            b.recovery_admits_submission(),
            "B must remain open at {start}"
        );
    }

    gate.release();
    wait_completed(&graph, HELPER_A);
    wait_until("both brokers did not re-arm after releasing A", || {
        a.recovery_ready() && b.recovery_ready()
    });
    for start in [672, 768, 864, 960, 1_056, 1_152, 1_248] {
        let output = render_frames(&graph, target, start, 96, &mut receiver);
        wait_completed(&graph, HELPER_A);
        wait_completed(&graph, HELPER_B);
        if start >= 960 {
            assert_exact_mix(&graph, &output, start, 96);
        }
    }
    graph.stop_processing();
}
