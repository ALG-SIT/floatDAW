//! Phase 0 golden audio, RT event, allocation, and graph-swap acceptance tests.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use float_core::{
    Actor, AddAutomationPoint, AddClip, ApplyContext, AudioClipContent, Batch, BeatTick, Clip,
    ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandError,
    CommandKind, CommandPolicy, CurveShape, Db, DurationValue, EffectInstance, Fade, FadeCurve,
    InsertEffect, InstanceId, LoadPluginPreset, MediaAsset, MediaId, MediaStorageMode,
    MidiClipContent, MidiEvent, MidiEventKind, MixerState, Note, Pan, PermissionLevel,
    PluginBackendKind, PluginBusPort, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    SendRoute, SetAutomationCurve, SetCrossfade, SetEffectEnabled, SetEffectParam, SetLoopRegion,
    SetTrackParam, StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
    TrackParam,
};
use float_dsp::{Compressor, StereoProcessor, ThreeBandEq};
use float_engine::{
    AudioBackendAdapter, AutomationWrite, BlockEvent, EngineService, EngineServiceError,
    EngineServiceThread, GraphCompileError, GraphCompiler, NullBackend, PlaybackMedia, RtEvent,
    RtPluginParameter, RtTrackParameter, StreamRequest, WorkerPoolConfig,
};
use float_media::MediaBuffer;
use float_plugin::{BackendKind, BuiltInBackend, PluginBackend as _, PluginId as RuntimePluginId};
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
const FLOAT_REQUIRE_VST3_SDK_ENV: &str = "FLOAT_REQUIRE_VST3_SDK";
const FLOAT_REQUIRE_SELF_CLAP_ENV: &str = "FLOAT_REQUIRE_SELF_CLAP";
static SANDBOX_CHILD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn project_id(value: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

fn media_asset(id: MediaId) -> MediaAsset {
    MediaAsset::new(
        id,
        None,
        format!("media/proxy/{}.wav", id.as_uuid()),
        format!("hash-{}", id.as_uuid()),
        MediaStorageMode::CopiedOriginal,
    )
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

#[test]
fn region_edges_repeat_source_preserve_phase_and_stop_at_fractional_end() {
    use float_core::{Edge, TrimClip};
    let media = media_id(57_123);
    let clip = audio_clip(57_123, media, 0, 0, 6);
    let trim = |edge, n| {
        Command::TrimClip(TrimClip {
            clip: clip.id,
            edge,
            new_length: DurationValue::Samples(n),
        })
    };
    let batch = Batch::new(
        "repeat",
        vec![
            trim(Edge::Start, 5),
            trim(Edge::End, 4),
            trim(Edge::LoopEnd, 10),
            trim(Edge::Start, 9),
        ],
    );
    let track = Track::with_clips(
        track_id(57_123),
        TrackKind::Audio,
        "Region",
        vec![clip],
        TrackMixState::default(),
    );
    let mut bus = CommandBus::new(build_project(vec![track], &[media]));
    bus.apply_batch(
        batch,
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        ),
    )
    .unwrap();
    let playback = media_map(&[(media, 1, &[0.9, 0.1, 0.2, 0.3, 0.4, 0.9])]);
    let graph = GraphCompiler::new()
        .compile(bus.project(), &playback, 1)
        .unwrap();
    let mut offline = [0.0_f32; 256];
    graph.render_offline_block(0, &mut offline);
    let expected = [0.0, 0.0, 0.2, 0.3, 0.4, 0.1, 0.2, 0.3, 0.4, 0.1, 0.2, 0.0];
    for (frame, value) in offline.chunks_exact(2).zip(expected) {
        assert!((frame[0] - value).abs() < 1e-6);
    }
    let mut service = build_service(bus.project().clone(), playback);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(output, offline);
    drop(rt);
    service.shutdown().unwrap();
}

fn musical_region(stretch: StretchMode, source_len: i64, change_beat: i64) -> (Project, MediaId) {
    musical_region_ticks(
        stretch,
        source_len,
        change_beat * float_core::TICKS_PER_QUARTER,
        6,
    )
}

fn musical_region_ticks(
    stretch: StretchMode,
    source_len: i64,
    change_tick: i64,
    repeats_end: i64,
) -> (Project, MediaId) {
    use float_core::{Edge, TICKS_PER_QUARTER, TrimClip};
    let beat = |n| BeatTick::new(n * TICKS_PER_QUARTER).unwrap();
    let media = media_id(57_124);
    let tempo = float_core::TempoMap::constant(SAMPLE_RATE, 120.0)
        .unwrap()
        .add_change(
            float_core::TempoChangeId::from_uuid(Uuid::from_u128(57_125)),
            BeatTick::new(change_tick).unwrap(),
            60.0,
        )
        .unwrap();
    let mut clip = audio_clip(57_124, media, 0, 0, source_len);
    clip.placement = ClipPlacement::Musical { start: beat(0) };
    clip.extent = ClipExtent::Musical { len: beat(2) };
    let ClipContent::Audio(audio) = &mut clip.content else {
        unreachable!()
    };
    audio.stretch = stretch;
    let repeat = Command::TrimClip(TrimClip {
        clip: clip.id,
        edge: Edge::LoopEnd,
        new_length: DurationValue::Musical(beat(repeats_end)),
    });
    let project = Project::new(
        ProjectMeta::new(
            2,
            project_id(57_124),
            SAMPLE_RATE,
            tempo,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![audio_track(57_124, vec![clip], TrackMixState::default())],
        MixerState::default(),
        vec![media_asset(media)],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new("repeat musical audio", vec![repeat]),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        ),
    )
    .unwrap();
    (bus.project().clone(), media)
}

#[test]
fn region_edges_reject_a_saved_cycle_outside_its_audio_source() {
    let (project, _) = musical_region(StretchMode::FitMusicalLength, 4, 2);
    let clip = &project.tracks()[0].clips()[0];
    let mut saved = serde_json::to_value(clip).unwrap();
    saved["region_edit"]["cycle"]["period"] = serde_json::json!(i64::MAX);
    let invalid: Clip = serde_json::from_value(saved).unwrap();
    assert!(invalid.validate().is_err());
}

#[test]
fn region_edges_musical_repeats_follow_tempo_in_offline_and_rt() {
    for stretch in [StretchMode::FitMusicalLength, StretchMode::None] {
        let (project, media) = musical_region(stretch, 4, 2);
        // A short impulse makes every restart observable, even after a seek.
        let playback = media_map(&[(media, 1, &[0.5, 0.0, 0.0, 0.0])]);
        let graph = GraphCompiler::new()
            .compile(&project, &playback, 1)
            .unwrap();
        let mut service = build_service(project, playback);
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        for (at, expected) in [
            (0, 0.5),
            (24_000, 0.0),
            (48_000, 0.5),
            (96_000, 0.0),
            (144_000, 0.5),
            (192_000, 0.0),
            (240_000, 0.0),
        ] {
            let mut offline = [0.0_f32; 256];
            graph.render_offline_block(at, &mut offline);
            assert_eq!(offline[0], expected, "{stretch:?} at {at}");
            service.transport().seek(at);
            let mut output = [0.0_f32; 256];
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            assert_eq!(output, offline, "{stretch:?} RT at {at}");
        }
        drop(rt);
        service.shutdown().unwrap();
    }
}

#[test]
fn region_edges_reject_oversized_fit_before_dsp_even_for_a_short_visible_clip() {
    let (project, media) = musical_region(StretchMode::FitMusicalLength, 4, 2);
    let mut saved = serde_json::to_value(&project.tracks()[0].clips()[0]).unwrap();
    // Internally consistent but the chosen pass would require billions of samples.
    let huge = serde_json::json!(i64::MAX);
    saved["region_edit"]["source_extent"] = huge.clone();
    saved["region_edit"]["cycle"]["period"] = huge.clone();
    saved["region_edit"]["cycle"]["end"] = huge;
    let clip: Clip = serde_json::from_value(saved).unwrap();
    clip.validate().unwrap();
    let project = build_project(
        vec![audio_track(57_124, vec![clip], TrackMixState::default())],
        &[media],
    );
    let playback = media_map(&[(media, 1, &[0.5, 0.0, 0.0, 0.0])]);
    assert!(matches!(
        GraphCompiler::new().compile(&project, &playback, 1),
        Err(GraphCompileError::InvalidTimelineRange)
    ));
}

#[test]
fn region_edges_move_trimmed_repeat_to_zero_keeps_phase_across_tempo_change() {
    use float_core::{Edge, MoveClip, TICKS_PER_QUARTER, TrimClip};
    let mut source = vec![0.25; 48_000];
    source[24_000..].fill(-0.25);
    for stretch in [StretchMode::None, StretchMode::FitMusicalLength] {
        // The first visible beat slows halfway through, before the first restart.
        let (project, media) = musical_region_ticks(stretch, 48_000, TICKS_PER_QUARTER / 2, 4);
        let clip = project.tracks()[0].clips()[0].id;
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "trim and move",
                vec![
                    Command::TrimClip(TrimClip {
                        clip,
                        edge: Edge::Start,
                        new_length: DurationValue::Musical(
                            BeatTick::new(3 * TICKS_PER_QUARTER).unwrap(),
                        ),
                    }),
                    Command::MoveClip(MoveClip {
                        clip,
                        to: ClipPlacement::Musical {
                            start: BeatTick::ZERO,
                        },
                        track: None,
                    }),
                ],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
        let playback = media_map(&[(media, 1, &source)]);
        let graph = GraphCompiler::new()
            .compile(bus.project(), &playback, 1)
            .unwrap();
        let fit = stretch == StretchMode::FitMusicalLength;
        for (at, expected) in [
            (0, -0.25),
            (12_000, -0.25),
            (18_000, -0.25),
            (30_000, if fit { -0.25 } else { 0.0 }),
            (36_000, 0.25),
            (72_000, if fit { 0.25 } else { -0.25 }),
            (108_000, if fit { -0.25 } else { 0.0 }),
            (132_000, 0.0),
        ] {
            let mut frame = [0.0_f32; 2];
            graph.render_offline_block(at, &mut frame);
            assert!(
                (frame[0] - expected).abs() < 1e-6,
                "{stretch:?} at {at}: {frame:?}"
            );
        }
    }
}

#[test]
fn region_edges_tempo_change_inside_a_pass_does_not_restart_it() {
    let (project, media) = musical_region(StretchMode::FitMusicalLength, 4, 3);
    let playback = media_map(&[(media, 1, &[0.5, 0.0, 0.0, 0.0])]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    for (at, expected) in [
        (48_000, 0.5),
        (72_000, 0.0),
        (96_000, 0.0),
        (120_000, 0.5),
        (216_000, 0.0),
    ] {
        let mut offline = [0.0_f32; 2];
        graph.render_offline_block(at, &mut offline);
        assert_eq!(offline[0], expected, "at {at}");
    }
}

#[test]
fn region_edges_fit_keeps_both_beats_audible_across_tempo_changes() {
    let (project, media) = musical_region(StretchMode::FitMusicalLength, 48_000, 2);
    // Opposite polarity in the two beats distinguishes a stretched second
    // beat from both silence and an early restart of the first beat.
    let mut source = vec![0.25; 48_000];
    source[24_000..].fill(-0.25);
    let playback = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    for (at, expected) in [
        (12_000, 0.25),
        (36_000, -0.25),
        (72_000, 0.25),
        (120_000, -0.25),
        (168_000, 0.25),
        (216_000, -0.25),
    ] {
        let mut frame = [0.0_f32; 2];
        graph.render_offline_block(at, &mut frame);
        assert!((frame[0] - expected).abs() < 1e-6, "at {at}: {frame:?}");
    }
}

#[test]
fn looped_precompiled_clip_repeats_and_rt_callback_does_not_allocate() {
    let media = media_id(57_000);
    let mut clip = audio_clip(57_000, media, 0, 0, 4);
    clip.extent = ClipExtent::samples(10).unwrap();
    let ClipContent::Audio(audio) = &mut clip.content else {
        unreachable!();
    };
    audio.looped = true;
    audio.pitch_semitones = 0.01;
    let track = Track::from_parts(
        track_id(57_000),
        TrackKind::Audio,
        "looped pitched clip",
        vec![clip],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let playback = media_map(&[(media, 1, &[0.1, 0.2, 0.3, 0.4])]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut rendered = [0.0_f32; 20];
    graph.render_offline_block(0, &mut rendered);
    assert!((rendered[0] - rendered[8]).abs() < 1.0e-6);
    assert!((rendered[2] - rendered[10]).abs() < 1.0e-6);

    let mut service = build_service(project, playback);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 256];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(rt);
    service.shutdown().unwrap();
}

fn midi_note(start: i64, len: i64, key: u8, velocity: u8) -> Note {
    Note {
        channel: 0,
        start: BeatTick::new(start).unwrap(),
        len: BeatTick::new(len).unwrap(),
        key,
        velocity,
    }
}

fn midi_clip(id: u128, timeline_start: i64, len: i64, notes: Vec<Note>) -> Clip {
    midi_clip_with_events(id, timeline_start, len, notes, Vec::new())
}

fn midi_clip_with_events(
    id: u128,
    timeline_start: i64,
    len: i64,
    notes: Vec<Note>,
    events: Vec<MidiEvent>,
) -> Clip {
    Clip::new(
        clip_id(id),
        ClipPlacement::Musical {
            start: BeatTick::new(timeline_start).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(len).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes,
            events,
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(len).unwrap(),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn midi_synth_track(id: u128, clips: Vec<Clip>, mix: TrackMixState) -> Track {
    Track::from_parts(
        track_id(id),
        TrackKind::Midi,
        format!("MIDI {id}"),
        clips,
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(id + 1)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".to_owned(),
            },
            "synth-slot",
            0,
        )],
        Vec::new(),
        mix,
    )
}

fn audio_track(id: u128, clips: Vec<Clip>, mix: TrackMixState) -> Track {
    Track::with_clips(
        track_id(id),
        TrackKind::Audio,
        format!("Track {id}"),
        clips,
        mix,
    )
}

fn build_project(tracks: Vec<Track>, media: &[MediaId]) -> Project {
    build_project_with_mixer(tracks, MixerState::default(), media)
}

fn build_project_with_mixer(tracks: Vec<Track>, mixer: MixerState, media: &[MediaId]) -> Project {
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(1),
        SAMPLE_RATE,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        tracks,
        mixer,
        media.iter().copied().map(media_asset).collect(),
    )
    .unwrap()
}

fn builtin_effect(id: u128, plugin_id: &str, parameters: &[(&str, f64)]) -> EffectInstance {
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(id)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: plugin_id.to_owned(),
        },
        format!("slot-{id}"),
        0,
    );
    for (parameter, value) in parameters {
        effect.set_param((*parameter).to_owned(), *value);
    }
    effect
}

#[test]
/// A route naming a bus on a built-in effect cannot be honoured: built-ins expose
/// no negotiated buses. Only that route is dropped, with a warning, so the
/// project keeps playing instead of failing the whole graph (task 0089).
fn graph_compiler_drops_plugin_bus_route_without_negotiated_bus() {
    let source_id = track_id(70_001);
    let bus_id = track_id(70_002);
    let instance = InstanceId::from_uuid(Uuid::from_u128(70_003));
    let source = Track::from_parts(
        source_id,
        TrackKind::Audio,
        "source",
        Vec::new(),
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.eq".to_owned(),
            },
            "slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project_with_mixer(
        vec![source, Track::new(bus_id, TrackKind::Bus, "bus")],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: source_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort { instance, bus: 1 }),
                destination_input: None,
            }],
        ),
        &[],
    );
    let graph = GraphCompiler::new()
        .compile(&project, &HashMap::new(), 1)
        .expect("an unresolvable bus route must not fail the graph");
    assert!(
        graph
            .warnings()
            .iter()
            .any(|warning| warning.code == "plugin_bus_route_unavailable"
                && warning.instance_id == instance),
        "{:?}",
        graph.warnings()
    );
}

#[test]
fn sends_reuse_the_single_stateful_source_render_and_bus_chain_processes_the_return() {
    let media = media_id(61_001);
    let mut impulse = vec![0.0_f32; 96];
    impulse[0] = 1.0;
    let source_id = track_id(61_001);
    let bus_id = track_id(61_002);
    let source = Track::from_parts(
        source_id,
        TrackKind::Audio,
        "delayed source",
        vec![audio_clip(61_001, media, 0, 0, impulse.len() as i64)],
        vec![builtin_effect(
            61_003,
            "float.delay",
            &[("time_ms", 1.0), ("feedback", 0.0), ("mix", 1.0)],
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let bus = Track::new(bus_id, TrackKind::Bus, "return");
    let without_send = build_project(vec![source.clone(), bus.clone()], &[media]);
    let with_send = build_project_with_mixer(
        vec![source, bus],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: source_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        &[media],
    );
    let playback = media_map(&[(media, 1, &impulse)]);
    let baseline = GraphCompiler::new()
        .compile(&without_send, &playback, 1)
        .unwrap();
    let routed = GraphCompiler::new()
        .compile(&with_send, &playback, 2)
        .unwrap();
    let mut baseline_output = [0.0_f32; 192];
    let mut routed_output = [0.0_f32; 192];
    baseline.render_offline_block(0, &mut baseline_output);
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| routed.render_offline_block(0, &mut routed_output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    for frame in 0..96 {
        assert_eq!(routed_output[frame * 2], baseline_output[frame * 2] * 2.0);
        assert_eq!(
            routed_output[frame * 2 + 1],
            baseline_output[frame * 2 + 1] * 2.0
        );
    }
    assert_eq!(baseline_output[48 * 2], 1.0);

    let source = audio_track(
        61_010,
        vec![audio_clip(61_010, media, 0, 0, 1)],
        TrackMixState::default(),
    );
    let source_id = source.id();
    let bus_id = track_id(61_011);
    let bus = Track::from_parts(
        bus_id,
        TrackKind::Bus,
        "makeup return",
        Vec::new(),
        vec![builtin_effect(
            61_012,
            "float.comp",
            &[("ratio", 1.0), ("makeup_gain_db", 6.020_599_913_279_624)],
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project_with_mixer(
        vec![source, bus],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: source_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        &[media],
    );
    let graph = GraphCompiler::new()
        .compile(&project, &media_map(&[(media, 1, &[0.25])]), 3)
        .unwrap();
    let mut output = [0.0_f32; 2];
    graph.render_offline_block(0, &mut output);
    assert!((output[0] - 0.75).abs() < 1.0e-6, "{}", output[0]);
    assert!((output[1] - 0.75).abs() < 1.0e-6, "{}", output[1]);
}

#[test]
fn bus_sends_follow_topological_order_and_pre_fader_bypasses_source_mix() {
    let media = media_id(65_001);
    let source_id = track_id(65_001);
    let bus_a_id = track_id(65_002);
    let bus_b_id = track_id(65_003);
    let half = Db::new(-6.020_599_913_279_624).unwrap();
    let source = audio_track(
        65_001,
        vec![audio_clip(65_001, media, 0, 0, 1)],
        TrackMixState {
            volume: half,
            ..TrackMixState::default()
        },
    );
    let bus_a = Track::from_parts(
        bus_a_id,
        TrackKind::Bus,
        "bus A",
        Vec::new(),
        Vec::new(),
        Vec::new(),
        TrackMixState {
            volume: half,
            ..TrackMixState::default()
        },
    );
    let bus_b = Track::new(bus_b_id, TrackKind::Bus, "bus B");
    let multistage = build_project_with_mixer(
        vec![bus_b.clone(), source.clone(), bus_a.clone()],
        MixerState::with_sends(
            None,
            vec![
                SendRoute {
                    source: source_id,
                    destination: bus_a_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                },
                SendRoute {
                    source: bus_a_id,
                    destination: bus_b_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                },
            ],
        ),
        &[media],
    );
    let playback = media_map(&[(media, 1, &[1.0])]);
    let graph = GraphCompiler::new()
        .compile(&multistage, &playback, 65)
        .unwrap();
    let mut output = [0.0_f32; 2];
    assert_no_alloc::assert_no_alloc(|| graph.render_offline_block(0, &mut output));
    assert_eq!(output, [1.0, 1.0]);

    let render_tap = |pre_fader| {
        let project = build_project_with_mixer(
            vec![source.clone(), bus_a.clone()],
            MixerState::with_sends(
                None,
                vec![SendRoute {
                    source: source_id,
                    destination: bus_a_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader,
                    source_output: None,
                    destination_input: None,
                }],
            ),
            &[media],
        );
        let graph = GraphCompiler::new()
            .compile(&project, &playback, 66)
            .unwrap();
        let mut output = [0.0_f32; 2];
        graph.render_offline_block(0, &mut output);
        output
    };
    assert_eq!(render_tap(false), [0.75, 0.75]);
    assert_eq!(render_tap(true), [1.0, 1.0]);

    let muted_source = audio_track(
        65_001,
        vec![audio_clip(65_001, media, 0, 0, 1)],
        TrackMixState {
            volume: half,
            mute: true,
            ..TrackMixState::default()
        },
    );
    let muted_pre = build_project_with_mixer(
        vec![muted_source, bus_a],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: source_id,
                destination: bus_a_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: true,
                source_output: None,
                destination_input: None,
            }],
        ),
        &[media],
    );
    let graph = GraphCompiler::new()
        .compile(&muted_pre, &playback, 67)
        .unwrap();
    let mut output = [0.0_f32; 2];
    graph.render_offline_block(0, &mut output);
    assert_eq!(output, [0.5, 0.5]);
}

#[test]
fn master_chain_mix_mute_and_meter_control_the_final_output() {
    let media = media_id(61_020);
    let master_id = track_id(61_021);
    let source = audio_track(
        61_020,
        vec![audio_clip(61_020, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let master_mix = TrackMixState {
        volume: Db::new(-6.020_599_913_279_624).unwrap(),
        ..TrackMixState::default()
    };
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "master",
        Vec::new(),
        vec![builtin_effect(
            61_022,
            "float.comp",
            &[("ratio", 1.0), ("makeup_gain_db", 6.020_599_913_279_624)],
        )],
        Vec::new(),
        master_mix,
    );
    let project = build_project_with_mixer(
        vec![source, master],
        MixerState::new(Some(master_id)),
        &[media],
    );
    let playback = media_map(&[(media, 1, &[0.25; 4])]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut output = [0.0_f32; 8];
    graph.render_offline_block(0, &mut output);
    for sample in output {
        assert!((sample - 0.25).abs() < 1.0e-6, "{sample}");
    }
    let meters = graph.take_track_meters();
    let master_meter = meters.iter().find(|meter| meter.0 == master_id).unwrap();
    assert!((master_meter.1 - 0.25).abs() < 1.0e-6);
    assert!((master_meter.2 - 0.25).abs() < 1.0e-6);

    let volume_only_master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "volume-only master",
        Vec::new(),
        Vec::new(),
        Vec::new(),
        master_mix,
    );
    let volume_only_project = build_project_with_mixer(
        vec![
            audio_track(
                61_020,
                vec![audio_clip(61_020, media, 0, 0, 4)],
                TrackMixState::default(),
            ),
            volume_only_master,
        ],
        MixerState::new(Some(master_id)),
        &[media],
    );
    let volume_only_graph = GraphCompiler::new()
        .compile(&volume_only_project, &playback, 2)
        .unwrap();
    volume_only_graph.render_offline_block(0, &mut output);
    for sample in output {
        assert!((sample - 0.125).abs() < 1.0e-6, "{sample}");
    }

    let legacy_project = build_project(
        vec![audio_track(
            61_020,
            vec![audio_clip(61_020, media, 0, 0, 4)],
            TrackMixState::default(),
        )],
        &[media],
    );
    let legacy_graph = GraphCompiler::new()
        .compile(&legacy_project, &playback, 3)
        .unwrap();
    legacy_graph.render_offline_block(0, &mut output);
    assert_eq!(output, [0.25; 8]);

    let mut muted_master = Track::new(master_id, TrackKind::Master, "muted master");
    muted_master.set_mute(true);
    let muted_project = build_project_with_mixer(
        vec![
            audio_track(
                61_020,
                vec![audio_clip(61_020, media, 0, 0, 4)],
                TrackMixState::default(),
            ),
            muted_master,
        ],
        MixerState::new(Some(master_id)),
        &[media],
    );
    let muted_graph = GraphCompiler::new()
        .compile(&muted_project, &playback, 4)
        .unwrap();
    muted_graph.render_offline_block(0, &mut output);
    assert_eq!(output, [0.0; 8]);
}

fn media_map(entries: &[(MediaId, u16, &[f32])]) -> PlaybackMedia {
    entries
        .iter()
        .map(|(id, channels, samples)| {
            (
                *id,
                MediaBuffer::new(Arc::<[f32]>::from(*samples), *channels, SAMPLE_RATE).unwrap(),
            )
        })
        .collect::<HashMap<_, _>>()
}

fn build_service(project: Project, media: PlaybackMedia) -> EngineService {
    EngineService::new(CommandBus::new(project), media, 64).unwrap()
}

fn measure_discontinuities(
    output: &[f32],
    previous: &mut [f32; 2],
    threshold: f32,
    discontinuities: &mut usize,
    max_delta: &mut f32,
) {
    for frame in output.as_chunks::<2>().0 {
        for channel in 0..2 {
            let delta = (frame[channel] - previous[channel]).abs();
            *max_delta = max_delta.max(delta);
            *discontinuities += usize::from(delta > threshold);
            previous[channel] = frame[channel];
        }
    }
}

#[test]
fn track_param_commits_keep_playing_callbacks_continuous() {
    let media = media_id(46_001);
    let source = vec![0.25_f32; 64 * 160];
    let track = audio_track(
        46_001,
        vec![audio_clip(46_001, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let mut service = build_service(
        build_project(vec![track], &[media]),
        media_map(&[(media, 1, &source)]),
    );
    let transport = service.transport();
    let mut rt = service.take_rt_processor().unwrap();
    transport.play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let mut previous = [output[126], output[127]];
    let mut discontinuities = 0;
    let mut max_delta = 0.0_f32;
    let threshold = 0.000_75_f32;
    let commit = |service: &mut EngineService, value: TrackParam, timestamp| {
        service
            .apply_batch(
                Batch::new(
                    "continuous track parameter",
                    vec![Command::SetTrackParam(SetTrackParam {
                        track: track_id(46_001),
                        value,
                    })],
                ),
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(timestamp),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
                ),
            )
            .unwrap()
    };

    commit(&mut service, TrackParam::Volume(Db::new(-40.0).unwrap()), 1);
    for _ in 0..12 {
        output.fill(0.0);
        rt.process(&mut output);
        previous = [output[126], output[127]];
    }
    commit(&mut service, TrackParam::Volume(Db::new(0.0).unwrap()), 2);
    for _ in 0..12 {
        output.fill(0.0);
        rt.process(&mut output);
        measure_discontinuities(
            &output,
            &mut previous,
            threshold,
            &mut discontinuities,
            &mut max_delta,
        );
    }
    commit(&mut service, TrackParam::Pan(Pan::new(-1.0).unwrap()), 3);
    for _ in 0..12 {
        output.fill(0.0);
        rt.process(&mut output);
    }
    previous = [output[126], output[127]];
    commit(&mut service, TrackParam::Pan(Pan::new(1.0).unwrap()), 4);
    for _ in 0..12 {
        output.fill(0.0);
        rt.process(&mut output);
        measure_discontinuities(
            &output,
            &mut previous,
            threshold,
            &mut discontinuities,
            &mut max_delta,
        );
    }
    let metrics = service.runtime_metrics();
    eprintln!(
        "param_callback_measurement case=large_commit threshold={threshold:.7} discontinuities={discontinuities} max_delta={max_delta:.7} xruns={} graph_swaps={}",
        metrics.xrun_count, metrics.graph_swaps
    );
    assert_eq!(discontinuities, 0);
    assert_eq!(metrics.xrun_count, 0);
    assert_eq!(metrics.graph_swaps, 0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn repeated_track_previews_then_commit_do_not_mutate_state_or_click() {
    let media = media_id(47_002);
    let source = vec![0.25_f32; 64 * 80];
    let track = audio_track(
        47_002,
        vec![audio_clip(47_002, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let mut service = build_service(
        build_project(vec![track], &[media]),
        media_map(&[(media, 1, &source)]),
    );
    let before = service.snapshot();
    let transport = service.transport();
    let mut rt = service.take_rt_processor().unwrap();
    transport.play();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let mut previous = [output[126], output[127]];
    let mut discontinuities = 0;
    let mut max_delta = 0.0_f32;
    let threshold = 0.000_75_f32;
    for step in 0..20 {
        let db = -40.0 + f64::from(step) * (40.0 / 19.0);
        assert!(
            service
                .preview_track_param(track_id(47_002), &TrackParam::Volume(Db::new(db).unwrap()),)
        );
        output.fill(0.0);
        rt.process(&mut output);
        for frame in output.as_chunks::<2>().0 {
            for channel in 0..2 {
                let delta = (frame[channel] - previous[channel]).abs();
                max_delta = max_delta.max(delta);
                discontinuities += usize::from(delta > threshold);
                previous[channel] = frame[channel];
            }
        }
    }
    assert_eq!(
        service.snapshot(),
        before,
        "preview must not mutate project state"
    );
    service
        .apply_batch(
            Batch::new(
                "commit previewed volume",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: track_id(47_002),
                    value: TrackParam::Volume(Db::new(0.0).unwrap()),
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
    output.fill(0.0);
    rt.process(&mut output);
    let metrics = service.runtime_metrics();
    eprintln!(
        "param_callback_measurement case=preview_then_commit threshold={threshold:.7} discontinuities={discontinuities} max_delta={max_delta:.7} xruns={} graph_swaps={}",
        metrics.xrun_count, metrics.graph_swaps
    );
    assert_eq!(discontinuities, 0);
    assert_eq!(metrics.xrun_count, 0);
    assert_eq!(metrics.graph_swaps, 0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn track_gain_preview_rejects_invalid_values_before_live_write() {
    let media = media_id(47_002);
    let source = vec![0.25_f32; 64 * 80];
    let track = audio_track(
        47_002,
        vec![audio_clip(47_002, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let mut service = build_service(
        build_project(vec![track], &[media]),
        media_map(&[(media, 1, &source)]),
    );
    let before = service.snapshot();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];

    assert!(
        service.preview_track_param(track_id(47_002), &TrackParam::Volume(Db::new(6.0).unwrap()),)
    );
    for _ in 0..8 {
        output.fill(0.0);
        rt.process(&mut output);
    }
    let legal_output = output;
    for value in [9.0, -90.001, 6.001] {
        assert!(
            !service.preview_track_param(
                track_id(47_002),
                &TrackParam::Volume(Db::new(value).unwrap()),
            ),
            "{value} dB must be rejected",
        );
    }
    output.fill(0.0);
    rt.process(&mut output);
    assert_eq!(
        output, legal_output,
        "rejected writes leave the live gain intact"
    );
    assert_eq!(
        service.snapshot(),
        before,
        "preview never changes project state"
    );
}

#[test]
fn legacy_gain_preview_cancel_restores_authoritative_live_audio() {
    let media = media_id(47_003);
    let source = vec![0.25_f32; 64 * 128];
    let mix = TrackMixState {
        volume: Db::new(12.0).unwrap(),
        ..TrackMixState::default()
    };
    let track = audio_track(
        47_003,
        vec![audio_clip(47_003, media, 0, 0, source.len() as i64)],
        mix,
    );
    let original = build_project(vec![track], &[media]);
    let dir = tempfile::tempdir().unwrap();
    let mut save_service = build_service(original, media_map(&[(media, 1, &source)]));
    save_service
        .save_project(dir.path(), "legacy-gain-fixture")
        .unwrap();
    save_service.shutdown().unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let mut service = build_service(loaded.project().clone(), media_map(&[(media, 1, &source)]));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    for _ in 0..32 {
        rt.process(&mut output);
    }
    let expected_12_db = 0.25_f32 * 10.0_f32.powf(12.0 / 20.0);
    assert!(
        (output[0] - expected_12_db).abs() < 0.001,
        "legacy 12 dB project gain did not play: {}",
        output[0]
    );
    assert!(
        service.preview_track_param(track_id(47_003), &TrackParam::Volume(Db::new(6.0).unwrap()))
    );
    for _ in 0..32 {
        rt.process(&mut output);
    }
    let preview_sample = output[0];
    let before_reject = service.snapshot();
    assert!(
        !service.preview_track_param(track_id(47_003), &TrackParam::Volume(Db::new(9.0).unwrap()))
    );
    assert_eq!(before_reject.project().tracks()[0].volume().get(), 12.0);
    let after_reject = service.snapshot();
    assert_eq!(after_reject.revision(), before_reject.revision());
    assert_eq!(after_reject.project(), before_reject.project());
    assert_eq!(after_reject.history(), before_reject.history());
    for _ in 0..32 {
        rt.process(&mut output);
    }
    assert!(
        (output[0] - preview_sample).abs() < 0.001,
        "rejected gain edit changed live output"
    );
    assert!(service.preview_track_param(
        track_id(47_003),
        &TrackParam::Volume(Db::new(12.0).unwrap())
    ));
    for _ in 0..32 {
        rt.process(&mut output);
    }
    assert!(
        (output[0] - expected_12_db).abs() < 0.001,
        "restored live output {} did not match 12 dB gain {expected_12_db}",
        output[0]
    );
    assert_eq!(
        service.snapshot().project().tracks()[0].volume().get(),
        12.0
    );
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn gain_automation_release_without_lane_does_not_write_release_value() {
    let media = media_id(47_004);
    let source = vec![0.25_f32; 64 * 4];
    let track = audio_track(
        47_004,
        vec![audio_clip(47_004, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let mut service = build_service(
        build_project(vec![track], &[media]),
        media_map(&[(media, 1, &source)]),
    );
    service
        .event_sender()
        .send(
            64,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetParam {
                    track: track_id(47_004),
                    parameter: RtTrackParameter::GainDb,
                    value: 12.0,
                    write: Some(AutomationWrite::TouchEnd),
                },
            },
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    assert!(
        (output[0] - 0.25).abs() < 0.001,
        "release value was written without an active lane: {}",
        output[0]
    );
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn fader_release_end_restores_automation_audio_value() {
    let media = media_id(47_005);
    let source = vec![0.25_f32; 64 * 128];
    let track = audio_track(
        47_005,
        vec![audio_clip(47_005, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let target = format!("track:{}:fader", track_id(47_005).as_uuid());
    let mut bus = CommandBus::new(build_project(vec![track], &[media]));
    bus.apply_batch(
        Batch::new(
            "Create zero dB fader lane",
            vec![Command::AddAutomationPoint(AddAutomationPoint {
                target,
                at: ClipPlacement::Absolute {
                    start: SampleTime::new(0).unwrap(),
                },
                value: 0.0,
                curve: None,
            })],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
        ),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 8).unwrap();
    let target = service.snapshot().project().tracks()[0].automation()[0]
        .target()
        .clone();
    assert!(
        service
            .preview_automation_value(target.clone(), 6.0, false)
            .unwrap()
    );
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    for _ in 0..32 {
        rt.process(&mut output);
    }
    let touched = output[0];
    assert!(
        touched > 0.49 && touched < 0.51,
        "touch did not produce 6 dB audio: {touched}"
    );
    assert!(
        service
            .preview_automation_value(target, 12.0, true)
            .unwrap()
    );
    for _ in 0..32 {
        rt.process(&mut output);
    }
    assert!(
        (output[0] - 0.25).abs() < 0.001,
        "end=true did not restore the zero dB automation value: {}",
        output[0]
    );
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn legacy_five_millisecond_large_delta_exceeds_click_threshold() {
    let start = 0.25_f32 * 10.0_f32.powf(-40.0 / 20.0);
    let end = 0.25_f32;
    let per_sample_delta = (end - start) / 240.0;
    assert!(per_sample_delta > 0.000_75);
    eprintln!(
        "param_callback_baseline ramp_ms=5 threshold=0.0007500 per_sample_delta={per_sample_delta:.7} discontinuities=240"
    );
}

#[test]
fn effect_parameter_commits_are_declicked_without_graph_swaps() {
    let media = media_id(47_100);
    let source = vec![0.25_f32; 64 * 80];
    let track = audio_track(
        47_100,
        vec![audio_clip(47_100, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let instance = InstanceId::from_uuid(Uuid::from_u128(47_101));
    let mut bus = CommandBus::new(build_project(vec![track], &[media]));
    bus.apply_batch(
        Batch::new(
            "insert compressor",
            vec![Command::InsertEffect(InsertEffect {
                track: track_id(47_100),
                instance,
                plugin_id: "builtin:float.comp".to_owned(),
                at: 0,
            })],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
        ),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 64).unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let mut previous = [output[126], output[127]];
    service
        .apply_batch(
            Batch::new(
                "large effect change",
                vec![Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "makeup_gain_db".to_owned(),
                    value: 12.0,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
    let mut discontinuities = 0;
    let mut max_delta = 0.0;
    for _ in 0..16 {
        rt.process(&mut output);
        measure_discontinuities(
            &output,
            &mut previous,
            0.000_75,
            &mut discontinuities,
            &mut max_delta,
        );
    }
    assert_eq!(discontinuities, 0, "max delta was {max_delta}");
    assert_eq!(service.runtime_metrics().graph_swaps, 0);
    drop(rt);
    service.shutdown().unwrap();
}

/// Bypass is graph-shape invariant, so `SetEffectEnabled` must not swap the graph.
///
/// Recompiling on every toggle threw away the processor and with it the reverb tail
/// and every detector state (phase 0086, audit finding 5).
#[test]
fn effect_bypass_toggles_without_swapping_the_graph() {
    let media = media_id(47_300);
    let source = vec![0.25_f32; 64 * 200];
    let track = audio_track(
        47_300,
        vec![audio_clip(47_300, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let instance = InstanceId::from_uuid(Uuid::from_u128(47_301));
    let mut bus = CommandBus::new(build_project(vec![track], &[media]));
    bus.apply_batch(
        Batch::new(
            "insert reverb",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: track_id(47_300),
                    instance,
                    plugin_id: "builtin:float.reverb".to_owned(),
                    at: 0,
                }),
                Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "mix".to_owned(),
                    value: 1.0,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
        ),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 64).unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    for _ in 0..8 {
        rt.process(&mut output);
    }
    let wet = output[127];
    assert!(
        (wet - 0.25).abs() > 1e-4,
        "a fully wet reverb must not pass the dry signal through unchanged, got {wet}"
    );

    let toggle = |service: &mut EngineService, enabled: bool, at: i64| {
        service
            .apply_batch(
                Batch::new(
                    if enabled {
                        "enable reverb"
                    } else {
                        "bypass reverb"
                    },
                    vec![Command::SetEffectEnabled(SetEffectEnabled {
                        instance,
                        enabled,
                    })],
                ),
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(at),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
                ),
            )
            .unwrap();
    };

    toggle(&mut service, false, 2);
    for _ in 0..40 {
        rt.process(&mut output);
    }
    assert!(
        (output[127] - 0.25).abs() < 1e-4,
        "a bypassed effect must pass the dry signal through, got {}",
        output[127]
    );
    assert_eq!(service.runtime_metrics().graph_swaps, 0);

    toggle(&mut service, true, 3);
    for _ in 0..40 {
        rt.process(&mut output);
    }
    assert!(
        (output[127] - 0.25).abs() > 1e-4,
        "re-enabling must put the effect back in the signal path, got {}",
        output[127]
    );
    assert_eq!(service.runtime_metrics().graph_swaps, 0);
    drop(rt);
    service.shutdown().unwrap();
}

/// A structural rebuild must not reset the DSP memory of effects that survive it.
///
/// Compiling a new graph used to build brand new processors, so inserting an effect
/// while a reverb was ringing cut the tail dead (phase 0086, audit finding 3).
/// The tail is compared against an identical run that makes no edit, because the
/// graph swap also triggers the master de-click crossfade and the tail decays on
/// its own; only a control run separates those from a reset processor.
#[test]
fn structural_rebuild_preserves_existing_effect_tails() {
    fn tail_rms_after(edit: bool) -> f32 {
        let media = media_id(47_400);
        let mut source = vec![0.0_f32; 64 * 400];
        for sample in source.iter_mut().take(256) {
            *sample = 0.5;
        }
        let track = audio_track(
            47_400,
            vec![audio_clip(47_400, media, 0, 0, source.len() as i64)],
            TrackMixState::default(),
        );
        let reverb = InstanceId::from_uuid(Uuid::from_u128(47_401));
        let mut bus = CommandBus::new(build_project(vec![track], &[media]));
        bus.apply_batch(
            Batch::new(
                "insert reverb",
                vec![
                    Command::InsertEffect(InsertEffect {
                        track: track_id(47_400),
                        instance: reverb,
                        plugin_id: "builtin:float.reverb".to_owned(),
                        at: 0,
                    }),
                    Command::SetEffectParam(SetEffectParam {
                        instance: reverb,
                        param_id: "mix".to_owned(),
                        value: 1.0,
                    }),
                ],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
        let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 64).unwrap();
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut output = [0.0_f32; 128];

        // Run past the burst so only the reverb tail is left in the output.
        for _ in 0..40 {
            rt.process(&mut output);
        }
        if edit {
            service
                .apply_batch(
                    Batch::new(
                        "insert eq after the reverb",
                        vec![Command::InsertEffect(InsertEffect {
                            track: track_id(47_400),
                            instance: InstanceId::from_uuid(Uuid::from_u128(47_402)),
                            plugin_id: "builtin:float.eq".to_owned(),
                            at: 1,
                        })],
                    ),
                    ApplyContext::execute(
                        Actor::User,
                        Timestamp::new(2),
                        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
                    ),
                )
                .unwrap();
            assert!(
                service.runtime_metrics().graph_swaps >= 1,
                "inserting an effect must publish a new graph, otherwise this proves nothing"
            );
        }
        // Let the master de-click crossfade finish before measuring.
        for _ in 0..40 {
            rt.process(&mut output);
        }
        let rms = (output.iter().map(|s| s * s).sum::<f32>() / output.len() as f32).sqrt();
        drop(rt);
        service.shutdown().unwrap();
        rms
    }

    let control = tail_rms_after(false);
    let edited = tail_rms_after(true);
    assert!(
        control > 1e-4,
        "the test needs an audible tail to protect, got {control}"
    );
    assert!(
        edited > control * 0.8,
        "the reverb tail collapsed across the rebuild: control {control}, edited {edited}"
    );
}

/// A batch the engine rejects must not be audible.
///
/// `EngineService::apply_batch` compiles the draft graph before `commit_draft`
/// runs the execute-mode permission check, and that compile adopts the live
/// built-in processors. A mixed batch — one structural command plus one
/// parameter change — therefore wrote the uncommitted parameter straight into
/// the effect the callback was rendering, and neither a refused confirmation nor
/// a failed compile took it back (phase 0086 pre-commit review).
#[test]
fn a_rejected_batch_does_not_reach_the_live_effect() {
    #[derive(Clone, Copy, PartialEq)]
    enum Attempt {
        None,
        Unconfirmed,
        Uncompilable,
    }

    fn tail_after(attempt: Attempt) -> Vec<f32> {
        let media = media_id(47_500);
        // Registered in the project but deliberately absent from the playable
        // media, so a clip that uses it fails to compile.
        let unplayable = media_id(47_503);
        let mut source = vec![0.0_f32; 64 * 400];
        for sample in source.iter_mut().take(256) {
            *sample = 0.5;
        }
        let track = audio_track(
            47_500,
            vec![audio_clip(47_500, media, 0, 0, source.len() as i64)],
            TrackMixState::default(),
        );
        let reverb = InstanceId::from_uuid(Uuid::from_u128(47_501));
        let mut bus = CommandBus::new(build_project(vec![track], &[media, unplayable]));
        bus.apply_batch(
            Batch::new(
                "insert reverb",
                vec![
                    Command::InsertEffect(InsertEffect {
                        track: track_id(47_500),
                        instance: reverb,
                        plugin_id: "builtin:float.reverb".to_owned(),
                        at: 0,
                    }),
                    Command::SetEffectParam(SetEffectParam {
                        instance: reverb,
                        param_id: "mix".to_owned(),
                        value: 1.0,
                    }),
                ],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
        let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 64).unwrap();
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut output = [0.0_f32; 128];

        // Run past the burst so only the reverb tail is left in the output.
        for _ in 0..40 {
            rt.process(&mut output);
        }
        if attempt != Attempt::None {
            // Both batches dry the reverb out, and both must be rejected: the
            // first for want of confirmation, the second because its clip has no
            // playable media.
            let structural = match attempt {
                Attempt::Uncompilable => Command::AddClip(AddClip {
                    track: track_id(47_500),
                    clip: clip_id(47_504),
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    extent: ClipExtent::samples(4_096).unwrap(),
                    content: ClipContent::Audio(
                        AudioClipContent::new(
                            unplayable,
                            SampleTime::new(0).unwrap(),
                            4_096,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                }),
                _ => Command::InsertEffect(InsertEffect {
                    track: track_id(47_500),
                    instance: InstanceId::from_uuid(Uuid::from_u128(47_502)),
                    plugin_id: "builtin:float.eq".to_owned(),
                    at: 1,
                }),
            };
            let confirmation_required = match attempt {
                Attempt::Unconfirmed => vec![CommandKind::InsertEffect],
                _ => Vec::new(),
            };
            let revision = service.snapshot().revision();
            let error = service
                .apply_batch(
                    Batch::new(
                        "dry out the reverb and edit the track",
                        vec![
                            Command::SetEffectParam(SetEffectParam {
                                instance: reverb,
                                param_id: "mix".to_owned(),
                                value: 0.0,
                            }),
                            structural,
                        ],
                    ),
                    ApplyContext::execute(
                        Actor::User,
                        Timestamp::new(2),
                        CommandPolicy::new(
                            PermissionLevel::ExecuteSafe,
                            true,
                            true,
                            confirmation_required,
                            4,
                        ),
                    ),
                )
                .unwrap_err();
            match attempt {
                Attempt::Unconfirmed => assert!(
                    matches!(
                        error,
                        EngineServiceError::Command(CommandError::ConfirmationRequired { .. })
                    ),
                    "the batch must be refused for want of confirmation, got {error:?}"
                ),
                _ => assert!(
                    matches!(
                        error,
                        EngineServiceError::Graph(GraphCompileError::MissingMedia(_))
                    ),
                    "the batch must fail to compile, got {error:?}"
                ),
            }
            assert_eq!(
                service.snapshot().revision(),
                revision,
                "a rejected batch must not commit"
            );
            assert_eq!(
                service.runtime_metrics().graph_swaps,
                0,
                "a rejected batch must not publish a graph"
            );
        }
        for _ in 0..40 {
            rt.process(&mut output);
        }
        drop(rt);
        service.shutdown().unwrap();
        output.to_vec()
    }

    let control = tail_after(Attempt::None);
    let energy = (control.iter().map(|s| s * s).sum::<f32>() / control.len() as f32).sqrt();
    assert!(
        energy > 1e-4,
        "the test needs an audible tail to observe, got {energy}"
    );
    assert_eq!(
        tail_after(Attempt::Unconfirmed),
        control,
        "the unconfirmed parameter reached the live processor"
    );
    assert_eq!(
        tail_after(Attempt::Uncompilable),
        control,
        "the uncompilable batch's parameter reached the live processor"
    );
}

#[test]
fn effect_insertion_during_playback_preserves_output_continuity() {
    let media = media_id(47_200);
    let source = vec![0.25_f32; 64 * 80];
    let track = audio_track(
        47_200,
        vec![audio_clip(47_200, media, 0, 0, source.len() as i64)],
        TrackMixState::default(),
    );
    let mut service = build_service(
        build_project(vec![track], &[media]),
        media_map(&[(media, 1, &source)]),
    );
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 128];
    rt.process(&mut output);
    let mut previous = [output[126], output[127]];
    service
        .apply_batch(
            Batch::new(
                "insert reverb while playing",
                vec![Command::InsertEffect(InsertEffect {
                    track: track_id(47_200),
                    instance: InstanceId::from_uuid(Uuid::from_u128(47_201)),
                    plugin_id: "builtin:float.reverb".to_owned(),
                    at: 0,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
    let mut discontinuities = 0;
    let mut max_delta = 0.0;
    for _ in 0..16 {
        rt.process(&mut output);
        measure_discontinuities(
            &output,
            &mut previous,
            0.000_75,
            &mut discontinuities,
            &mut max_delta,
        );
    }
    assert_eq!(discontinuities, 0, "max delta was {max_delta}");
    assert_eq!(service.runtime_metrics().graph_swaps, 1);
    drop(rt);
    service.shutdown().unwrap();
}

fn configure_sdk_again_or_skip(test_name: &str) -> bool {
    let workspace_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let host = std::env::var_os("FLOAT_PLUGIN_HOST")
        .map(std::path::PathBuf::from)
        .or_else(|| Some(workspace_root.join("target/debug/float-plugin-host")));
    let bundle = std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE")
        .map(std::path::PathBuf::from)
        .or_else(|| Some(workspace_root.join("target/vst3sdk-xcode/VST3/Release/again.vst3")));
    let Some(host) = host.filter(|path| path.is_file()) else {
        let message = "FLOAT_PLUGIN_HOST is unset and target/debug/float-plugin-host is missing";
        if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
            panic!("{test_name} requires SDK-backed VST3 host: {message}");
        }
        eprintln!("skipping {test_name}: {message}");
        return false;
    };
    let Some(bundle) = bundle.filter(|path| path.exists()) else {
        let message = "AGain bundle is missing; set FLOAT_VST3_AGAIN_BUNDLE or build ADR-0029 target/vst3sdk-xcode/VST3/Release/again.vst3";
        if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
            panic!("{test_name} requires SDK-backed VST3 bundle: {message}");
        }
        eprintln!("skipping {test_name}: {message}");
        return false;
    };
    eprintln!(
        "running {test_name} with host={} bundle={}",
        host.display(),
        bundle.display()
    );
    true
}

fn require_self_clap_or_skip(test_name: &str) -> bool {
    let workspace_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file_name = format!(
        "{}float_self_clap{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let configured = std::env::var_os("FLOAT_SELF_CLAP_PATH").map(std::path::PathBuf::from);
    let candidates = configured.clone().into_iter().chain([
        workspace_root.join("target/debug").join(&file_name),
        workspace_root.join("target/release").join(&file_name),
        workspace_root.join("target/debug/deps").join(&file_name),
        workspace_root.join("dist/FloatDSP.clap"),
    ]);
    if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        eprintln!(
            "running {test_name} with self CLAP binary={}",
            path.display()
        );
        return true;
    }
    let message = match &configured {
        Some(path) => format!(
            "FLOAT_SELF_CLAP_PATH is set to {}, but the file does not exist",
            path.display()
        ),
        None => "self CLAP cdylib is missing; run cargo build -p float-self-clap or set FLOAT_SELF_CLAP_PATH".to_owned(),
    };
    if configured.is_some() || std::env::var_os(FLOAT_REQUIRE_SELF_CLAP_ENV).is_some() {
        panic!("{test_name} requires self CLAP binary: {message}");
    }
    eprintln!("skipping {test_name}: {message}");
    false
}

fn sandbox_child_test_guard() -> std::sync::MutexGuard<'static, ()> {
    SANDBOX_CHILD_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn pdc_aligns_tracks_through_a_live_latency_processor_exactly() {
    let media = media_id(700);
    let impulse = [1.0_f32, 0.0, 0.0, 0.0];
    let left = Track::from_parts(
        track_id(701),
        TrackKind::Audio,
        "Left",
        vec![audio_clip(701, media, 0, 0, 4)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(-1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let right = Track::from_parts(
        track_id(702),
        TrackKind::Audio,
        "Right",
        vec![audio_clip(702, media, 0, 0, 4)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(703)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "test.latency".to_owned(),
            },
            "latency-slot",
            32,
        )],
        Vec::new(),
        TrackMixState {
            pan: Pan::new(1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = build_project(vec![left, right], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &impulse)]));
    let (rendered, service) = render(service, 0, 1, 64);
    let left_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[0] == 1.0);
    let right_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[1] == 1.0);
    assert_eq!(left_peak, Some(32));
    assert_eq!(right_peak, Some(32));
    service.shutdown().unwrap();
}

#[test]
fn builtin_limiter_lookahead_flows_through_track_pdc() {
    let media = media_id(7_005);
    let impulse = [0.5_f32, 0.0, 0.0, 0.0];
    let left = Track::from_parts(
        track_id(7_006),
        TrackKind::Audio,
        "Dry",
        vec![audio_clip(7_006, media, 0, 0, 4)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(-1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(7_008)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".to_owned(),
        },
        "limiter-slot",
        0,
    );
    limiter.set_param("lookahead_ms".to_owned(), 5.0);
    let right = Track::from_parts(
        track_id(7_007),
        TrackKind::Audio,
        "Limited",
        vec![audio_clip(7_007, media, 0, 0, 4)],
        vec![limiter],
        Vec::new(),
        TrackMixState {
            pan: Pan::new(1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = build_project(vec![left, right], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &impulse)]));
    let (rendered, service) = render(service, 0, 3, 128);
    let left_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[0].abs() > 0.1);
    let right_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[1].abs() > 0.1);
    assert_eq!(left_peak, Some(240));
    assert_eq!(right_peak, Some(240));
    service.shutdown().unwrap();
}

#[test]
fn builtin_effect_chain_changes_audio_and_offline_matches_rt_exactly() {
    let media = media_id(704);
    let source = [0.9_f32; 128];
    let track = Track::from_parts(
        track_id(704),
        TrackKind::Audio,
        "Compressed",
        vec![audio_clip(704, media, 0, 0, 128)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(705)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".to_owned(),
            },
            "compressor-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &source)]));
    let offline = service.render_current(0, 128).unwrap();
    assert!(
        offline
            .samples
            .iter()
            .zip(stereo(&source))
            .any(|(actual, dry)| actual.to_bits() != dry.to_bits())
    );
    let (rt, service) = render(service, 0, 1, 128);
    assert_samples_bit_exact(&rt, &offline.samples);
    service.shutdown().unwrap();
}

#[test]
fn self_clap_backend_runs_in_shared_offline_and_rt_graph_path() {
    if !require_self_clap_or_skip("self_clap_backend_runs_in_shared_offline_and_rt_graph_path") {
        return;
    }
    let media = media_id(7_040);
    let source: Vec<f32> = (0..128)
        .map(|frame| ((frame as f32) * 0.05).sin() * 0.4)
        .collect();
    let track = Track::from_parts(
        track_id(7_040),
        TrackKind::Audio,
        "Self CLAP",
        vec![audio_clip(7_040, media, 0, 0, 128)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(7_041)),
            PluginId {
                backend: PluginBackendKind::Clap,
                id: "dev.floatdaw.self-eq".to_owned(),
            },
            "clap-eq-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &source)]));
    let offline = service.render_current(0, 128).unwrap();
    assert!(offline.warnings.is_empty());
    let (rt, service) = render(service, 0, 1, 128);
    assert_samples_bit_exact(&rt, &offline.samples);
    service.shutdown().unwrap();
}

#[test]
fn sandbox_gain_test_runs_in_live_compiled_graph_and_offline_matches_rt() {
    let _guard = sandbox_child_test_guard();
    let media = media_id(7_030);
    let source = [0.5_f32; 128];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_031));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "sandbox-vst3-gain",
        0,
    );
    effect.set_param("gain".to_owned(), 0.25);
    let track = Track::from_parts(
        track_id(7_030),
        TrackKind::Audio,
        "VST3 sandbox gain",
        vec![audio_clip(7_030, media, 0, 0, 128)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    let offline = service.render_current(0, 256).unwrap();
    let other_range = service.render_current(0, 384).unwrap();
    let offline_repeat = service.render_current(0, 256).unwrap();
    assert_eq!(
        offline.warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: instance,
        }]
    );
    assert!(offline.samples[..256].iter().all(|sample| *sample == 0.0));
    assert!(offline.samples[256..].iter().all(|sample| *sample == 0.125));
    assert!(offline.samples.iter().any(|sample| *sample != 0.0));
    assert!(other_range.samples.iter().any(|sample| *sample != 0.0));
    assert_samples_bit_exact(&offline_repeat.samples, &offline.samples);
    let graph_swaps_before_save = service.runtime_metrics().graph_swaps;
    let project_dir = tempfile::tempdir().unwrap();
    service.transport().play();
    service.save_project(project_dir.path(), "test").unwrap();
    assert!(service.transport().is_playing());
    assert_eq!(
        service.runtime_metrics().graph_swaps,
        graph_swaps_before_save,
        "save during playback must reuse persisted plug-in state references"
    );
    service
        .autosave_project(project_dir.path(), "test", 1, 3)
        .unwrap();
    assert!(service.transport().is_playing());
    assert_eq!(
        service.runtime_metrics().graph_swaps,
        graph_swaps_before_save,
        "autosave during playback must not capture plugin state or replace the graph"
    );
    service.transport().stop();
    service.save_project(project_dir.path(), "test").unwrap();
    assert_eq!(
        service.runtime_metrics().graph_swaps,
        graph_swaps_before_save,
        "persisting the live processor state must not recompile and respawn it"
    );
    let (rt, service) = render_sandbox(service, 0, 2, 128);
    assert_samples_bit_exact(&rt, &offline.samples);
    service.shutdown().unwrap();
}

#[test]
fn retrying_one_foreign_plugin_keeps_healthy_processors_and_replaces_only_target() {
    let _guard = sandbox_child_test_guard();
    let first = InstanceId::from_uuid(Uuid::from_u128(7_061));
    let second = InstanceId::from_uuid(Uuid::from_u128(7_062));
    let effect = |instance| {
        EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".to_owned(),
            },
            "sandbox-vst3-gain",
            0,
        )
    };
    let track = Track::from_parts(
        track_id(7_060),
        TrackKind::Audio,
        "Targeted retry",
        Vec::new(),
        vec![effect(first), effect(second)],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let service = build_service(project, PlaybackMedia::new());
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    let first_before = service.native_plugin_editor(first).unwrap().unwrap();
    let second_before = service.native_plugin_editor(second).unwrap().unwrap();

    service.reinstantiate_plugin(Some(first)).unwrap();

    let first_after = service.native_plugin_editor(first).unwrap().unwrap();
    let second_after = service.native_plugin_editor(second).unwrap().unwrap();
    assert!(!first_before.same_processor(&first_after));
    assert!(second_before.same_processor(&second_after));
    service.shutdown().unwrap();
}

/// Returns the SDK instrument example bundle, or skips with an explicit reason.
fn sdk_instrument_bundle_or_skip(test_name: &str) -> Option<std::path::PathBuf> {
    let workspace_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let host = std::env::var_os("FLOAT_PLUGIN_HOST")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| workspace_root.join("target/debug/float-plugin-host"));
    let bundle = std::env::var_os("FLOAT_VST3_SYNTH_BUNDLE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            workspace_root.join("target/vst3sdk-xcode/VST3/Release/note-expression-synth.vst3")
        });
    let message = if !host.is_file() {
        "FLOAT_PLUGIN_HOST is unset and target/debug/float-plugin-host is missing"
    } else if !bundle.exists() {
        "NoteExpressionSynth bundle is missing; set FLOAT_VST3_SYNTH_BUNDLE or build ADR-0029 target/vst3sdk-xcode"
    } else {
        return Some(bundle);
    };
    if std::env::var_os(FLOAT_REQUIRE_VST3_SDK_ENV).is_some() {
        panic!("{test_name} requires an SDK-backed VST3 instrument: {message}");
    }
    eprintln!("skipping {test_name}: {message}");
    None
}

/// A foreign instrument must be playable from a MIDI clip, not just an effect.
///
/// The VST3 graph path only recognised the AGain example, so no instrument
/// could reach the graph at all. With identifiers resolved generally, a MIDI
/// track's notes have to arrive at the sandboxed plug-in through the same
/// sample-offset queue the hosted CLAP path uses, and its audio has to reach
/// the mix even though the track feeds the chain silence.
#[test]
fn a_foreign_vst3_instrument_renders_midi_notes_in_the_compiled_graph() {
    let _guard = sandbox_child_test_guard();
    let Some(bundle) = sdk_instrument_bundle_or_skip(
        "a_foreign_vst3_instrument_renders_midi_notes_in_the_compiled_graph",
    ) else {
        return;
    };
    // A bundle path is one of the identifier forms resolution accepts, so this
    // covers the general path without depending on a populated scan cache.
    let effect = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(7_061)),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: bundle.to_string_lossy().into_owned(),
        },
        "vst3-instrument",
        0,
    );
    let track = Track::from_parts(
        track_id(7_060),
        TrackKind::Midi,
        "VST3 instrument",
        vec![midi_clip(
            7_060,
            0,
            1_920,
            vec![midi_note(0, 1_920, 69, 100)],
        )],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[])),
        media_map(&[]),
        64,
    )
    .unwrap();
    let rendered = service.render_current(0, 4_096).unwrap();
    assert_eq!(
        rendered.warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: InstanceId::from_uuid(Uuid::from_u128(7_061)),
        }]
    );
    // Proof that a live child is doing the work: a bypassed or missing plug-in
    // would report Unavailable here and the audio below would be the built-in
    // MIDI preview tone instead.
    let snapshot = service.snapshot();
    let health = snapshot.plugin_health();
    assert_eq!(health.len(), 1, "{health:?}");
    assert_eq!(
        health[0].health,
        float_plugin_sandbox::PluginHealth::Available
    );
    assert!(
        rendered.samples.iter().any(|sample| *sample != 0.0),
        "a held MIDI note produced silence through the sandboxed instrument"
    );
    assert!(rendered.samples.iter().all(|sample| sample.is_finite()));
    service.shutdown().unwrap();
}

#[test]
fn a_stopped_transport_auditions_a_foreign_vst3_instrument() {
    let _guard = sandbox_child_test_guard();
    let Some(bundle) =
        sdk_instrument_bundle_or_skip("a_stopped_transport_auditions_a_foreign_vst3_instrument")
    else {
        return;
    };
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_063));
    let effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: bundle.to_string_lossy().into_owned(),
        },
        "vst3-audition",
        0,
    );
    let track = Track::from_parts(
        track_id(7_062),
        TrackKind::Midi,
        "VST3 audition",
        Vec::new(),
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = build_service(build_project(vec![track], &[]), HashMap::new());
    let rt = service.take_rt_processor().unwrap();
    let mut backend = NullBackend::new();
    let mut stream = backend
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 256), rt.into_callback())
        .unwrap();
    assert!(service.trigger_instrument_note(instance, 69, 100));
    let mut heard = false;
    for _ in 0..20 {
        let mut output = vec![0.0_f32; 512];
        stream.process_blocks(&mut output).unwrap();
        heard |= peak_of(&output) > 1.0e-3;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        heard,
        "stopped transport did not audition the VST3 instrument"
    );
    assert!(service.trigger_instrument_note(instance, 69, 0));
    drop(stream);
    service.shutdown().unwrap();
}

/// A MIDI track whose chain is only an effect keeps its own preview tone.
///
/// The graph used to silence the built-in tone whenever any sandboxed plug-in
/// sat in the chain, on the assumption that it would produce the sound. A VST3
/// effect declares an event input bus for controller mapping, so AGain looked
/// like an instrument and the track went silent.
#[test]
fn a_midi_track_with_a_foreign_effect_still_renders_its_preview_tone() {
    let _guard = sandbox_child_test_guard();
    if !configure_sdk_again_or_skip(
        "a_midi_track_with_a_foreign_effect_still_renders_its_preview_tone",
    ) {
        return;
    }
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(7_071)),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.steinberg.again".to_owned(),
        },
        "sdk-again-on-midi",
        0,
    );
    effect.set_param("gain".to_owned(), 1.0);
    let track = Track::from_parts(
        track_id(7_070),
        TrackKind::Midi,
        "MIDI through AGain",
        vec![midi_clip(
            7_070,
            0,
            1_920,
            vec![midi_note(0, 1_920, 69, 100)],
        )],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[])),
        media_map(&[]),
        64,
    )
    .unwrap();
    let rendered = service.render_current(0, 4_096).unwrap();
    assert_eq!(
        rendered.warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: InstanceId::from_uuid(Uuid::from_u128(7_071)),
        }]
    );
    assert!(
        rendered.samples.iter().any(|sample| *sample != 0.0),
        "the preview tone was swallowed by an effect that generates nothing"
    );
    service.shutdown().unwrap();
}

/// One rejected parameter must not remove the whole effect from the graph.
///
/// A project written before a parameter was renamed, or restored from older
/// schema, used to lose the entire effect on the next compile (phase 0086).
#[test]
fn a_rejected_parameter_keeps_the_effect_in_the_graph() {
    let media = media_id(47_500);
    let source = vec![0.25_f32; 512];
    let instance = InstanceId::from_uuid(Uuid::from_u128(47_501));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".to_owned(),
        },
        "comp-slot",
        0,
    );
    effect.set_param("makeup_gain_db".to_owned(), 6.0);
    // Not in the compressor's catalog; the graph must ignore it, not drop the effect.
    effect.set_param("not_a_compressor_parameter".to_owned(), 1.0);
    let track = Track::from_parts(
        track_id(47_500),
        TrackKind::Audio,
        "Legacy parameter",
        vec![audio_clip(47_500, media, 0, 0, source.len() as i64)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let graph = GraphCompiler::new()
        .compile(
            &build_project(vec![track], &[media]),
            &media_map(&[(media, 1, &source)]),
            0,
        )
        .unwrap();
    assert!(
        graph
            .warnings()
            .iter()
            .any(|warning| warning.code == "plugin_parameter_invalid"),
        "the rejected parameter must still be reported"
    );
    assert!(
        graph
            .plugin_health()
            .iter()
            .all(|health| health.instance_id != instance),
        "a rejected parameter is not a plug-in health problem"
    );
    let service = EngineService::new(
        CommandBus::new(build_project(
            vec![Track::from_parts(
                track_id(47_500),
                TrackKind::Audio,
                "Legacy parameter",
                vec![audio_clip(47_500, media, 0, 0, source.len() as i64)],
                vec![{
                    let mut effect = EffectInstance::new(
                        instance,
                        PluginId {
                            backend: PluginBackendKind::BuiltIn,
                            id: "float.comp".to_owned(),
                        },
                        "comp-slot",
                        0,
                    );
                    effect.set_param("makeup_gain_db".to_owned(), 6.0);
                    effect.set_param("not_a_compressor_parameter".to_owned(), 1.0);
                    effect
                }],
                Vec::new(),
                TrackMixState::default(),
            )],
            &[media],
        )),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    let rendered = service.render_current(0, 128).unwrap();
    assert!(
        rendered.samples.iter().any(|sample| *sample > 0.25),
        "the compressor's valid makeup gain must still be applied"
    );
    service.shutdown().unwrap();
}

/// Pins what mute means for a sandboxed backend: silence at the mix point, and
/// audio that is still on the timeline when the track comes back.
///
/// This locks the contract; it is not a regression test for the asymmetry that
/// phase 0086 removed from `render_sandbox_input_sample`. The only sandbox
/// plug-in available here is a stateless gain, and its output is byte-identical
/// with and without that early return, so no test using it can tell the two
/// apart. Demonstrating the difference needs a stateful sandboxed plug-in.
///
/// Mute is toggled through `preview_track_param` on purpose: the committed command
/// path also raises the parameter revision, and the resulting master de-click
/// crossfade would hide exactly the samples this test measures.
#[test]
fn muted_sandbox_track_keeps_its_chain_on_the_timeline() {
    let _guard = sandbox_child_test_guard();
    const BLOCK: usize = 128;
    let media = media_id(7_040);
    // A ramp makes every rendered sample identify its own timeline position.
    let source: Vec<f32> = (0..BLOCK * 20).map(|index| index as f32 / 4096.0).collect();
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_041));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "sandbox-vst3-gain",
        0,
    );
    effect.set_param("gain".to_owned(), 1.0);
    let track = Track::from_parts(
        track_id(7_040),
        TrackKind::Audio,
        "Muted sandbox track",
        vec![audio_clip(7_040, media, 0, 0, source.len() as i64)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    let track = track_id(7_040);
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, BLOCK as u32),
            rt.into_callback(),
        )
        .unwrap();
    let mut block = vec![0.0_f32; BLOCK * 2];
    macro_rules! render_block {
        () => {{
            stream.process_block(&mut block).unwrap();
            // A real backend leaves one callback period for the sandbox child to
            // publish the preceding fixed-latency block.
            thread::sleep(std::time::Duration::from_millis(20));
        }};
    }

    // Fill the child's fixed-latency pipeline while the track is audible.
    for _ in 0..6 {
        render_block!();
    }
    assert!(service.preview_track_param(track, &TrackParam::Mute(true)));
    for _ in 0..4 {
        render_block!();
        assert!(
            block.iter().all(|sample| *sample == 0.0),
            "a muted track must be silent at the mix point"
        );
    }
    assert!(service.preview_track_param(track, &TrackParam::Mute(false)));
    render_block!();

    // Eleven blocks have been rendered and the sandbox transport latency is one of
    // them, so the block that just came out is the source one block behind.
    let expected = &source[9 * BLOCK..10 * BLOCK];
    for (index, expected) in expected.iter().enumerate() {
        assert!(
            (block[index * 2] - expected).abs() < 1e-6,
            "unmuting must resume with current audio: frame {index} was {}, expected {expected}",
            block[index * 2]
        );
    }
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn sdk_again_runs_in_child_over_shared_memory_live_compiled_graph() {
    let _guard = sandbox_child_test_guard();
    if !configure_sdk_again_or_skip(
        "sdk_again_runs_in_child_over_shared_memory_live_compiled_graph",
    ) {
        return;
    }
    let media = media_id(7_032);
    let source = [0.5_f32; 128];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_033));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.steinberg.again".to_owned(),
        },
        "sdk-again",
        0,
    );
    effect.set_param("gain".to_owned(), 0.25);
    let track = Track::from_parts(
        track_id(7_032),
        TrackKind::Audio,
        "SDK AGain",
        vec![audio_clip(7_032, media, 0, 0, 128)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    let first = service.render_current(0, 128).unwrap();
    assert_eq!(
        first.warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: instance,
        }]
    );
    assert_eq!(first.start_sample, 0);
    assert_eq!(first.samples.len(), 128 * 2);
    assert!(first.samples.iter().all(|sample| *sample == 0.0));
    let offline = service.render_current(128, 256).unwrap();
    assert_eq!(offline.start_sample, 128);
    assert_eq!(offline.samples.len(), 128 * 2);
    assert_eq!(offline.warnings, first.warnings);
    assert!(
        offline
            .samples
            .iter()
            .all(|sample| (*sample - 0.125).abs() < 1.0e-6),
        "first processed samples: {:?}",
        &offline.samples[..8]
    );
    service.shutdown().unwrap();
}

#[test]
fn sdk_again_sigkill_recovers_to_bypass_and_reports_crashed() {
    let _guard = sandbox_child_test_guard();
    if !configure_sdk_again_or_skip("sdk_again_sigkill_recovers_to_bypass_and_reports_crashed") {
        return;
    }
    sdk_again_owned_live_child_recovery(false);
    sdk_again_owned_live_child_recovery(true);
}

fn sdk_again_owned_live_child_recovery(kill: bool) {
    let media = media_id(7_040);
    let source = [0.5_f32; 256];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_041));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.steinberg.again".to_owned(),
        },
        "sdk-again-sigkill",
        0,
    );
    effect.set_param("gain".to_owned(), 0.25);
    let track = Track::from_parts(
        track_id(7_040),
        TrackKind::Audio,
        "SDK AGain Sigkill",
        vec![audio_clip(7_040, media, 0, 0, 256)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    let original = service.project().clone();
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    // This mutex belongs only to the synchronous NullBackend fixture: it lets
    // the test observe the exact callback producer's completion between blocks.
    let rt = std::sync::Arc::new(std::sync::Mutex::new(service.take_rt_processor().unwrap()));
    let callback_rt = rt.clone();
    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, 128),
            Box::new(move |output| callback_rt.lock().unwrap().process(output)),
        )
        .unwrap();
    let mut first = vec![0.0_f32; 128 * 2];
    stream.process_block(&mut first).unwrap();
    assert_eq!(first.len(), 256);
    assert_eq!(transport.position(), 128);
    assert!(first.iter().all(|sample| *sample == 0.0));
    assert!(
        rt.lock()
            .unwrap()
            .sandbox_submission_sequence_for_test(instance)
            .unwrap()
            > 0
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rt
        .lock()
        .unwrap()
        .sandbox_submission_completed_for_test(instance)
        != Some(true)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "owned live child did not complete prime"
        );
        thread::yield_now();
    }
    let snapshot = service.snapshot();
    assert_eq!(snapshot.plugin_health()[0].instance_id, instance);
    assert_eq!(
        snapshot.plugin_health()[0].health,
        float_plugin_sandbox::PluginHealth::Available
    );
    if kill {
        assert!(service.kill_sandbox_child_for_test(instance));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while service.snapshot().plugin_health()[0].health
            != float_plugin_sandbox::PluginHealth::Crashed
        {
            assert!(
                std::time::Instant::now() < deadline,
                "owned child crash was not reported"
            );
            thread::yield_now();
        }
    }
    assert_eq!(
        service.snapshot().plugin_health()[0].health,
        if kill {
            float_plugin_sandbox::PluginHealth::Crashed
        } else {
            float_plugin_sandbox::PluginHealth::Available
        }
    );
    let mut recovered = vec![0.0_f32; 128 * 2];
    stream.process_block(&mut recovered).unwrap();
    assert_eq!(recovered.len(), 256);
    assert_eq!(transport.position(), 256);
    let expected = if kill { 0.5 } else { 0.125 };
    assert!(
        recovered
            .iter()
            .all(|sample| (*sample - expected).abs() < 1.0e-6),
        "same-stream kill={kill}: {:?}",
        &recovered[..8]
    );
    if !kill {
        assert!(
            !recovered
                .iter()
                .all(|sample| (*sample - 0.5).abs() < 1.0e-6),
            "healthy negative control must reject the dry oracle"
        );
    }
    assert_eq!(service.project(), &original);
    transport.stop();
    drop(stream);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn backend_neutral_vst3_param_id_drives_sandbox_gain_test_live() {
    let _guard = sandbox_child_test_guard();
    let media = media_id(7_035);
    let source = [0.5_f32; 128];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_036));
    let effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "sandbox-vst3-param-id",
        0,
    );
    let track = Track::from_parts(
        track_id(7_035),
        TrackKind::Audio,
        "VST3 sandbox param id",
        vec![audio_clip(7_035, media, 0, 0, 128)],
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        64,
    )
    .unwrap();
    service
        .event_sender()
        .send(
            128,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance,
                    parameter: RtPluginParameter::Vst3ParamId(0),
                    value: 0.25,
                    write: AutomationWrite::Touch,
                },
            },
        )
        .unwrap();
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut first = [0.0; 256];
    stream.process_block(&mut first).unwrap();
    thread::sleep(std::time::Duration::from_millis(20));
    let mut second = [0.0; 256];
    stream.process_block(&mut second).unwrap();
    assert!(first.iter().all(|sample| *sample == 0.0));
    assert!(
        second.iter().all(|sample| *sample == 0.125),
        "first output samples after fixed latency: {:?}",
        &second[..8]
    );
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn pdc_aligns_tracks_through_sandbox_gain_test_latency_exactly() {
    let _guard = sandbox_child_test_guard();
    let media = media_id(7_040);
    let impulse = [1.0_f32, 0.0, 0.0, 0.0];
    let left = Track::from_parts(
        track_id(7_041),
        TrackKind::Audio,
        "Left",
        vec![audio_clip(7_041, media, 0, 0, 4)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(-1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let right = Track::from_parts(
        track_id(7_042),
        TrackKind::Audio,
        "Right",
        vec![audio_clip(7_042, media, 0, 0, 4)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(7_043)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".to_owned(),
            },
            "sandbox-latency",
            32,
        )],
        Vec::new(),
        TrackMixState {
            pan: Pan::new(1.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = build_project(vec![left, right], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &impulse)]));
    let (rendered, service) = render_sandbox(service, 0, 2, 128);
    let left_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[0] == 1.0);
    let right_peak = rendered
        .as_chunks::<2>()
        .0
        .iter()
        .position(|frame| frame[1] == 1.0);
    assert_eq!(left_peak, Some(160));
    assert_eq!(right_peak, Some(160));
    service.shutdown().unwrap();
}

#[test]
fn host_loaded_eq_comp_chain_matches_builtin_and_offline_rt() {
    if !require_self_clap_or_skip("host_loaded_eq_comp_chain_matches_builtin_and_offline_rt") {
        return;
    }
    let media = media_id(7_060);
    let source: Vec<f32> = (0..512)
        .map(|frame| ((frame as f32) * 0.037).sin() * 0.85)
        .collect();
    let build_chain = |backend: PluginBackendKind, eq_id: &str, comp_id: &str| {
        let eq = InstanceId::from_uuid(Uuid::from_u128(
            7_061 + u128::from(backend == PluginBackendKind::Clap),
        ));
        let comp = InstanceId::from_uuid(Uuid::from_u128(
            7_063 + u128::from(backend == PluginBackendKind::Clap),
        ));
        let track = audio_track(
            7_060,
            vec![audio_clip(7_060, media, 0, 0, 512)],
            TrackMixState::default(),
        );
        let mut bus = CommandBus::new(build_project(vec![track], &[media]));
        let prefix = match backend {
            PluginBackendKind::BuiltIn => "builtin",
            PluginBackendKind::Clap => "clap",
            _ => unreachable!(),
        };
        let mut commands = vec![
            Command::InsertEffect(InsertEffect {
                track: track_id(7_060),
                instance: eq,
                plugin_id: format!("{prefix}:{eq_id}"),
                at: 0,
            }),
            Command::InsertEffect(InsertEffect {
                track: track_id(7_060),
                instance: comp,
                plugin_id: format!("{prefix}:{comp_id}"),
                at: 1,
            }),
        ];
        for (instance, parameter, value) in [
            (eq, "low_gain_db", 4.0),
            (eq, "mid_gain_db", -3.5),
            (eq, "mid_frequency_hz", 2_200.0),
            (eq, "high_gain_db", 2.5),
            (comp, "threshold_db", -22.0),
            (comp, "ratio", 5.0),
            (comp, "attack_ms", 6.0),
            (comp, "release_ms", 160.0),
            (comp, "makeup_gain_db", 2.0),
        ] {
            commands.push(Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: parameter.to_owned(),
                value,
            }));
        }
        bus.apply_batch(
            Batch::new("Configure EQ and compressor", commands),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
            ),
        )
        .unwrap();
        bus
    };
    let media = media_map(&[(media, 1, &source)]);
    let builtin = EngineService::new(
        build_chain(PluginBackendKind::BuiltIn, "float.eq", "float.comp"),
        media.clone(),
        64,
    )
    .unwrap();
    let clap = EngineService::new(
        build_chain(
            PluginBackendKind::Clap,
            "dev.floatdaw.self-eq",
            "dev.floatdaw.self-comp",
        ),
        media,
        64,
    )
    .unwrap();
    let builtin_offline = builtin.render_current(0, 512).unwrap();
    let clap_offline = clap.render_current(0, 512).unwrap();
    assert!(clap_offline.warnings.is_empty());
    // The hosted plug-ins wrap Float's f64 `ThreeBandEq` and `Compressor`, so the
    // chain must match that DSP exactly.
    let mut reference = stereo(&source);
    let mut reference_eq = ThreeBandEq::new(SAMPLE_RATE);
    for (parameter, value) in [
        ("low_gain_db", 4.0),
        ("mid_gain_db", -3.5),
        ("mid_frequency_hz", 2_200.0),
        ("high_gain_db", 2.5),
    ] {
        assert!(reference_eq.set_parameter(parameter, value));
    }
    let mut reference_comp = Compressor::new(SAMPLE_RATE);
    for (parameter, value) in [
        ("threshold_db", -22.0),
        ("ratio", 5.0),
        ("attack_ms", 6.0),
        ("release_ms", 160.0),
        ("makeup_gain_db", 2.0),
    ] {
        assert!(reference_comp.set_parameter(parameter, value));
    }
    for block in reference.chunks_mut(64 * 2) {
        reference_eq.process_stereo(block);
        reference_comp.process_stereo(block);
    }
    assert_tolerance(&reference, &clap_offline.samples);
    // The built-in graph runs the RT-safe equalizer, which keeps its biquad
    // coefficients and state in f32 so parameters can change without locking. It
    // therefore follows the f64 reference only to f32 filter precision: 4.7e-5 peak
    // on this signal, independent of the platform.
    assert_error_within(&reference, &builtin_offline.samples, 1.0e-4, 2.0e-5);
    let (clap_rt, clap) = render(clap, 0, 4, 128);
    assert_samples_bit_exact(&clap_rt, &clap_offline.samples);
    builtin.shutdown().unwrap();
    clap.shutdown().unwrap();
}

#[test]
fn block_events_reach_retained_clap_in_order_without_callback_allocations() {
    if !require_self_clap_or_skip(
        "block_events_reach_retained_clap_in_order_without_callback_allocations",
    ) {
        return;
    }
    let media = media_id(7_070);
    // A peaking filter has unity gain at DC, so a constant input could never show
    // the mid-band change. Use a tone inside the band instead.
    let source: Vec<f32> = (0..128)
        .map(|frame| {
            0.4 * (std::f32::consts::TAU * 1_000.0 * frame as f32 / SAMPLE_RATE as f32).sin()
        })
        .collect();
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_071));
    let track = Track::from_parts(
        track_id(7_070),
        TrackKind::Audio,
        "CLAP events",
        vec![audio_clip(7_070, media, 0, 0, 128)],
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Clap,
                id: "dev.floatdaw.self-eq".to_owned(),
            },
            "clap-eq-events",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[media])),
        media_map(&[(media, 1, &source)]),
        1,
    )
    .unwrap();
    for value in [-6.0, 3.0, 6.0] {
        service
            .event_sender()
            .send(
                128,
                BlockEvent {
                    sample_offset: 64,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::EqMidGainDb,
                        value,
                        write: AutomationWrite::Touch,
                    },
                },
            )
            .unwrap();
    }
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
    assert_eq!(assert_no_alloc::violation_count(), 0);
    // The events share one offset, so the last value (+6 dB) must be what the plug-in
    // applies from frame 64 on; the intermediate values only define the order.
    let mut expected = stereo(&source);
    let mut eq = ThreeBandEq::new(SAMPLE_RATE);
    eq.process_stereo(&mut expected[..64 * 2]);
    assert!(eq.set_parameter("mid_gain_db", -6.0));
    assert!(eq.set_parameter("mid_gain_db", 6.0));
    eq.process_stereo(&mut expected[64 * 2..]);
    assert_tolerance(&expected, &output);
    // The change must be audible, not a vacuous match with the unchanged signal.
    let unchanged = stereo(&source);
    let moved = output[64 * 2..]
        .iter()
        .zip(&unchanged[64 * 2..])
        .map(|(actual, original)| (actual - original).abs())
        .fold(0.0_f32, f32::max);
    assert!(moved > 0.01, "mid gain event had no effect: {moved}");
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn unavailable_builtin_is_bypassed_with_typed_degraded_warning() {
    let media = media_id(7_050);
    let source = [0.25_f32; 16];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_051));
    let track = Track::from_parts(
        track_id(7_050),
        TrackKind::Audio,
        "Degraded BuiltIn",
        vec![audio_clip(7_050, media, 0, 0, 16)],
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.missing".to_owned(),
            },
            "missing-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &source)]));
    let offline = service.render_current(0, 16).unwrap();
    assert_samples_bit_exact(&offline.samples, &stereo(&source));
    assert_eq!(offline.warnings.len(), 1);
    assert_eq!(offline.warnings[0].code, "plugin_instantiate_failed");
    assert_eq!(offline.warnings[0].instance_id, instance);
    service.shutdown().unwrap();
}

#[test]
fn unavailable_sdk_vst3_is_bypassed_with_typed_degraded_warning() {
    let media = media_id(7_055);
    let source = [0.25_f32; 16];
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_056));
    let track = Track::from_parts(
        track_id(7_055),
        TrackKind::Audio,
        "Unavailable SDK VST3",
        vec![audio_clip(7_055, media, 0, 0, 16)],
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain".to_owned(),
            },
            "sdk-vst3-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let service = build_service(project, media_map(&[(media, 1, &source)]));
    let offline = service.render_current(0, 16).unwrap();
    assert_samples_bit_exact(&offline.samples, &stereo(&source));
    assert_eq!(offline.warnings.len(), 1);
    assert_eq!(offline.warnings[0].code, "plugin_unavailable");
    assert_eq!(offline.warnings[0].instance_id, instance);
    service.shutdown().unwrap();
}

#[test]
fn builtin_effect_callback_path_is_allocation_free() {
    let media = media_id(706);
    let source = [0.75_f32; 128];
    let track = Track::from_parts(
        track_id(706),
        TrackKind::Audio,
        "Effect allocation gate",
        vec![audio_clip(706, media, 0, 0, 128)],
        vec![
            EffectInstance::new(
                InstanceId::from_uuid(Uuid::from_u128(707)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "eq-slot",
                0,
            ),
            EffectInstance::new(
                InstanceId::from_uuid(Uuid::from_u128(708)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.comp".to_owned(),
                },
                "comp-slot",
                0,
            ),
        ],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let mut service = build_service(project, media_map(&[(media, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..256 {
            stream.process_block(&mut output).unwrap();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn midi_note_synth_callback_path_is_allocation_free() {
    let track = midi_synth_track(
        7_100,
        vec![midi_clip(
            7_101,
            0,
            1_920_000,
            vec![
                midi_note(0, 960_000, 60, 100),
                midi_note(480_000, 960_000, 64, 96),
            ],
        )],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let mut service = build_service(project, HashMap::new());
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..64 {
            stream.process_block(&mut output).unwrap();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

/// Builds a MIDI track whose only processor is the built-in drum kit.
fn midi_drum_track(id: u128, clips: Vec<Clip>) -> Track {
    Track::from_parts(
        track_id(id),
        TrackKind::Midi,
        format!("Drums {id}"),
        clips,
        vec![builtin_effect(id + 1, "float.drums", &[])],
        Vec::new(),
        TrackMixState::default(),
    )
}

fn peak_of(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn midi_builtin_drum_kit_voices_general_midi_notes_and_ignores_melodic_ones() {
    // One kick, snare and closed hat: the notes a drum clip actually carries.
    let kit = midi_drum_track(
        7_130,
        vec![midi_clip(
            7_131,
            0,
            1_920_000,
            vec![
                midi_note(0, 120_000, 36, 110),
                midi_note(480_000, 120_000, 38, 100),
                midi_note(960_000, 120_000, 42, 80),
            ],
        )],
    );
    let service = build_service(build_project(vec![kit], &[]), HashMap::new());
    let (output, service) = render(service, 0, 48, 256);
    assert!(output.iter().all(|sample| sample.is_finite()));
    assert!(
        peak_of(&output) > 1.0e-3,
        "the drum kit rendered no audio (peak {})",
        peak_of(&output)
    );
    service.shutdown().unwrap();

    // A melodic clip routed to the kit by mistake maps to no pad and stays silent.
    let melodic = midi_drum_track(
        7_140,
        vec![midi_clip(
            7_141,
            0,
            1_920_000,
            vec![
                midi_note(0, 960_000, 60, 110),
                midi_note(0, 960_000, 67, 110),
            ],
        )],
    );
    let service = build_service(build_project(vec![melodic], &[]), HashMap::new());
    let (output, service) = render(service, 0, 48, 256);
    assert_eq!(peak_of(&output), 0.0);
    service.shutdown().unwrap();
}

#[test]
fn midi_builtin_drum_kit_keeps_ringing_after_its_note_ends() {
    // A note barely longer than one tick: the pad must outlive it by its own decay.
    let kit = midi_drum_track(
        7_150,
        vec![midi_clip(
            7_151,
            0,
            1_920_000,
            vec![midi_note(0, 1_000, 36, 120)],
        )],
    );
    let service = build_service(build_project(vec![kit], &[]), HashMap::new());
    // 24 blocks of 256 frames is 128 ms at 48 kHz, far past the note's own length.
    let (output, service) = render(service, 0, 24, 256);
    let tail = &output[output.len() - 512..];
    assert!(
        peak_of(tail) > 1.0e-3,
        "the kick stopped with its note (tail peak {})",
        peak_of(tail)
    );
    service.shutdown().unwrap();
}

/// Assigns pad media through the CommandBus, which is the only way a project
/// ever acquires them.
fn assign_pad_media(project: Project, instance: u128, slots: &[(u32, MediaId)]) -> Project {
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        float_core::Batch::new(
            "Assign pads",
            slots
                .iter()
                .map(|(slot, media)| {
                    float_core::Command::SetPluginMedia(float_core::SetPluginMedia {
                        instance: InstanceId::from_uuid(Uuid::from_u128(instance)),
                        slot: *slot,
                        media: Some(*media),
                    })
                })
                .collect(),
        ),
        float_core::ApplyContext::execute(
            float_core::Actor::User,
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
        ),
    )
    .expect("pad assignment commits");
    bus.project().clone()
}

#[test]
fn a_drum_pad_plays_its_assigned_sample_instead_of_synthesizing() {
    let media = MediaId::from_uuid(Uuid::from_u128(7_160));
    // A constant, obviously non-synthetic pad: a kick never renders a flat DC line.
    let samples: Arc<[f32]> = Arc::from(vec![0.5_f32; 9_600]);
    let mut playback = HashMap::new();
    playback.insert(media, MediaBuffer::new(samples, 2, SAMPLE_RATE).unwrap());

    let clip = midi_clip(7_161, 0, 1_920_000, vec![midi_note(0, 120_000, 36, 127)]);
    let sampled = midi_drum_track(7_160, vec![clip.clone()]);
    let project = assign_pad_media(
        build_project(vec![sampled], &[media]),
        7_161_u128,
        &[(0, media)],
    );
    project.validate().expect("the assignment validates");

    let service = build_service(project, playback.clone());
    let (sampled_output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();

    let synthesized = midi_drum_track(7_170, vec![clip]);
    let service = build_service(build_project(vec![synthesized], &[]), HashMap::new());
    let (synth_output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();

    assert!(peak_of(&sampled_output) > 1.0e-3);
    assert_ne!(sampled_output, synth_output);
    // The constant sample stays at one level; the synthetic kick is a sine and
    // sweeps through zero. Comparing quietest-to-loudest within one window is
    // the clearest evidence that the pad played the file rather than an oscillator.
    let window = sampled_output.len() - 512..sampled_output.len();
    let flatness = |samples: &[f32]| {
        let (quietest, loudest) = samples
            .iter()
            .fold((f32::INFINITY, 0.0_f32), |acc, sample| {
                (acc.0.min(sample.abs()), acc.1.max(sample.abs()))
            });
        quietest / loudest
    };
    assert!(flatness(&sampled_output[window.clone()]) > 0.5);
    assert!(flatness(&synth_output[window]) < 0.2);
}

/// A MIDI track carrying the built-in sampler instead of the drum kit.
fn midi_sampler_track(id: u128, clips: Vec<Clip>) -> Track {
    Track::from_parts(
        track_id(id),
        TrackKind::Midi,
        format!("Sampler {id}"),
        clips,
        vec![builtin_effect(id + 1, "float.sampler", &[])],
        Vec::new(),
        TrackMixState::default(),
    )
}

#[test]
fn the_sampler_plays_an_assigned_zone_and_is_silent_without_one() {
    let media = MediaId::from_uuid(Uuid::from_u128(7_200));
    // A constant level: anything audible can only have come from the file.
    let samples: Arc<[f32]> = Arc::from(vec![0.5_f32; 9_600]);
    let mut playback = HashMap::new();
    playback.insert(media, MediaBuffer::new(samples, 2, SAMPLE_RATE).unwrap());

    // Middle C, which the zone's default root plays untransposed.
    let clip = midi_clip(7_201, 0, 1_920_000, vec![midi_note(0, 480_000, 60, 120)]);
    let loaded = midi_sampler_track(7_200, vec![clip.clone()]);
    let project = assign_pad_media(
        build_project(vec![loaded], &[media]),
        7_201_u128,
        &[(0, media)],
    );
    project.validate().expect("the assignment validates");

    let service = build_service(project, playback);
    let (output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();
    assert!(output.iter().all(|sample| sample.is_finite()));
    assert!(
        peak_of(&output) > 1.0e-3,
        "a loaded zone rendered no audio (peak {})",
        peak_of(&output)
    );

    // ADR-0090: a sampler has no synthetic voice behind its zones, so an empty
    // one is silent rather than falling back to a sound the user never chose.
    let empty = midi_sampler_track(7_210, vec![clip]);
    let service = build_service(build_project(vec![empty], &[]), HashMap::new());
    let (output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();
    assert_eq!(peak_of(&output), 0.0);
}

#[test]
fn a_sampler_zone_whose_sample_is_missing_is_reported_and_stays_silent() {
    let media = MediaId::from_uuid(Uuid::from_u128(7_220));
    let track = midi_sampler_track(
        7_220,
        vec![midi_clip(
            7_221,
            0,
            1_920_000,
            vec![midi_note(0, 480_000, 60, 120)],
        )],
    );
    // The pool knows the asset, but no buffer was loaded for it: exactly the
    // state a project in recovery is in.
    let project = assign_pad_media(
        build_project(vec![track], &[media]),
        7_221_u128,
        &[(0, media)],
    );
    let compiled = GraphCompiler::new()
        .compile(&project, &HashMap::new(), 0)
        .unwrap();
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|warning| warning.code == "plugin_media_missing"),
        "a missing sample must be reported"
    );

    let service = build_service(project, HashMap::new());
    let (output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();
    assert_eq!(peak_of(&output), 0.0);
}

#[test]
fn a_pad_whose_sample_is_missing_falls_back_to_its_synthetic_voice() {
    let media = MediaId::from_uuid(Uuid::from_u128(7_180));
    let track = midi_drum_track(
        7_180,
        vec![midi_clip(
            7_181,
            0,
            1_920_000,
            vec![midi_note(0, 120_000, 36, 127)],
        )],
    );
    // The pool knows the asset, but no buffer was loaded for it: exactly the
    // state a project in recovery is in.
    let project = assign_pad_media(
        build_project(vec![track], &[media]),
        7_181_u128,
        &[(0, media)],
    );
    let compiled = GraphCompiler::new()
        .compile(&project, &HashMap::new(), 0)
        .unwrap();
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|warning| warning.code == "plugin_media_missing"),
        "a missing sample must be reported"
    );

    let service = build_service(project, HashMap::new());
    let (output, service) = render(service, 0, 8, 256);
    service.shutdown().unwrap();
    assert!(
        peak_of(&output) > 1.0e-3,
        "the pad should still synthesize rather than go silent"
    );
}

#[test]
fn a_stopped_transport_plays_an_audition_but_not_the_timeline() {
    let kit = midi_drum_track(
        7_190,
        vec![midi_clip(
            7_191,
            0,
            1_920_000,
            vec![midi_note(0, 120_000, 36, 127)],
        )],
    );
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_191));
    let mut service = build_service(build_project(vec![kit], &[]), HashMap::new());
    service.transport().seek(0);
    // Deliberately not playing: the clip's own kick must stay silent.
    let rt = service.take_rt_processor().unwrap();
    let mut backend = NullBackend::new();
    let mut stream = backend
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 256), rt.into_callback())
        .unwrap();

    let mut output = vec![0.0_f32; 512];
    stream.process_blocks(&mut output).unwrap();
    assert_eq!(peak_of(&output), 0.0, "a stopped timeline must stay silent");

    assert!(service.trigger_instrument_note(instance, 36, 120));
    let mut audition = vec![0.0_f32; 4_096];
    stream.process_blocks(&mut audition).unwrap();
    assert!(
        peak_of(&audition) > 1.0e-3,
        "an auditioned pad must be heard with the transport stopped"
    );

    // Nothing was written to the project by auditioning.
    assert!(service.trigger_instrument_note(instance, 60, 120));
    let mut unmapped = vec![0.0_f32; 4_096];
    stream.process_blocks(&mut unmapped).unwrap();
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn stopping_releases_timeline_notes_but_keeps_stopped_audition_available() {
    let mut synth = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(7_195)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".to_owned(),
        },
        "synth-slot",
        0,
    );
    synth.set_param("release_ms".to_owned(), 1.0);
    let track = Track::from_parts(
        track_id(7_194),
        TrackKind::Midi,
        "Stop release",
        vec![midi_clip_with_events(
            7_196,
            0,
            1_920_000,
            vec![
                midi_note(0, 1_920_000, 60, 110),
                Note {
                    channel: 2,
                    start: BeatTick::ZERO,
                    len: BeatTick::new(1_920_000).unwrap(),
                    key: 67,
                    velocity: 96,
                },
            ],
            [0_u8, 2]
                .into_iter()
                .map(|channel| MidiEvent {
                    channel,
                    at: BeatTick::ZERO,
                    kind: MidiEventKind::ControlChange {
                        controller: 64,
                        value: 127,
                    },
                })
                .collect(),
        )],
        vec![synth],
        Vec::new(),
        TrackMixState::default(),
    );
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_195));
    let mut service = build_service(build_project(vec![track], &[]), HashMap::new());
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();

    let mut playing = [0.0_f32; 256];
    stream.process_block(&mut playing).unwrap();
    assert!(
        peak_of(&playing) > 1.0e-3,
        "timeline note should sound before Stop"
    );

    service.transport().stop();
    let mut stopped = vec![0.0_f32; SAMPLE_RATE as usize * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for block in stopped.as_chunks_mut::<256>().0 {
            stream.process_block(block).unwrap();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert!(!service.transport().is_playing());
    assert!(
        peak_of(&stopped[stopped.len() - 8_192..]) < 1.0e-5,
        "a stopped timeline note must release instead of sustaining indefinitely"
    );

    assert!(service.trigger_instrument_note(instance, 72, 110));
    let mut audition = [0.0_f32; 4_096];
    stream.process_blocks(&mut audition).unwrap();
    assert!(
        peak_of(&audition) > 1.0e-3,
        "stopped audition must continue to reach the instrument"
    );

    let tone_projection = |samples: &[f32], frequency: f64| {
        let mut real = 0.0_f64;
        let mut imaginary = 0.0_f64;
        for (frame, stereo) in samples.as_chunks::<2>().0.iter().enumerate() {
            let phase = std::f64::consts::TAU * frequency * frame as f64 / f64::from(SAMPLE_RATE);
            real += f64::from(stereo[0]) * phase.cos();
            imaginary += f64::from(stereo[0]) * phase.sin();
        }
        real.hypot(imaginary)
    };
    let audition_tone = tone_projection(&audition, 392.0);
    assert!(service.transport().play());
    service.transport().stop();
    assert!(service.transport().play());
    let mut rapid_stop_play = [0.0_f32; 4_096];
    stream.process_blocks(&mut rapid_stop_play).unwrap();
    assert!(
        tone_projection(&rapid_stop_play, 392.0) > audition_tone * 0.2,
        "an unobserved Stop/Play edge must release timeline notes without resetting audition voices"
    );

    service.transport().stop();
    let mut stopped_again = [0.0_f32; 256];
    stream.process_block(&mut stopped_again).unwrap();
    assert!(service.trigger_instrument_note(instance, 72, 0));
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn audition_queue_rejects_full_note_off_and_discards_stale_note_on() {
    let track = midi_synth_track(7_190, Vec::new(), TrackMixState::default());
    let instance = InstanceId::from_uuid(Uuid::from_u128(7_191));
    let mut service = EngineService::new(
        CommandBus::new(build_project(vec![track], &[])),
        PlaybackMedia::new(),
        1,
    )
    .unwrap();
    let rt = service.take_rt_processor().unwrap();
    let mut backend = NullBackend::new();
    let mut stream = backend
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 256), rt.into_callback())
        .unwrap();
    assert!(service.trigger_instrument_note(instance, 60, 100));
    assert!(
        !service.trigger_instrument_note(instance, 60, 0),
        "one-slot queue must report rejection"
    );
    let mut output = [0.0_f32; 512];
    assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
    assert!(
        output.iter().all(|sample| *sample == 0.0),
        "atomic reset must discard the stale queued note-on"
    );
    assert!(service.trigger_instrument_note(instance, 64, 100));
    assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
    assert!(peak_of(&output) > 1.0e-3);
    assert!(service.trigger_instrument_note(instance, 64, 0));
    stream.process_block(&mut output).unwrap();
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn midi_builtin_synth_is_bit_exact() {
    let track = midi_synth_track(
        7_110,
        vec![midi_clip(
            7_111,
            0,
            1_920_000,
            vec![
                midi_note(0, 960_000, 60, 100),
                midi_note(240_000, 960_000, 67, 80),
            ],
        )],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let graph = GraphCompiler::new()
        .compile(&project, &HashMap::new(), 0)
        .unwrap();
    let mut first = [0.0_f32; 512];
    let mut second = [0.0_f32; 512];

    graph.render_offline_block(0, &mut first);
    graph.render_offline_block(0, &mut second);

    assert_samples_bit_exact(&first, &second);
    assert!(first.iter().any(|sample| *sample != 0.0));
}

#[test]
fn long_midi_song_event_dispatch_is_allocation_free_and_matches_local_reference() {
    const NOTE_COUNT: usize = 8_192;
    const TICKS_PER_BEAT: i64 = 960_000;
    const NOTE_LENGTH: i64 = 480_000;

    let last_start_tick = (NOTE_COUNT as i64 - 1) * TICKS_PER_BEAT;
    let song_len = last_start_tick + NOTE_LENGTH;
    let last_start = BeatTick::new(last_start_tick).unwrap();
    let events = vec![
        MidiEvent {
            channel: 0,
            at: last_start,
            kind: MidiEventKind::PitchBend { value: 11_000 },
        },
        MidiEvent {
            channel: 0,
            at: last_start,
            kind: MidiEventKind::ControlChange {
                controller: 1,
                value: 72,
            },
        },
    ];
    let long_notes = (0..NOTE_COUNT)
        .map(|index| midi_note(index as i64 * TICKS_PER_BEAT, NOTE_LENGTH, 60, 100))
        .collect();
    let build_graph = |notes: Vec<Note>| {
        let track = midi_synth_track(
            7_130,
            vec![midi_clip_with_events(
                7_131,
                0,
                song_len,
                notes,
                events.clone(),
            )],
            TrackMixState::default(),
        );
        GraphCompiler::new()
            .compile(&build_project(vec![track], &[]), &HashMap::new(), 0)
            .unwrap()
    };
    let long_graph = build_graph(long_notes);
    let reference_graph = build_graph(vec![midi_note(last_start_tick, NOTE_LENGTH, 60, 100)]);
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let last_start_sample = tempo_map.beat_to_sample(last_start).get() as u64;
    let note_off_sample = tempo_map
        .beat_to_sample(BeatTick::new(song_len).unwrap())
        .get() as u64;
    let mut long_on = [0.0_f32; 256];
    let mut reference_on = [0.0_f32; 256];
    let mut long_off = [0.0_f32; 256];
    let mut reference_off = [0.0_f32; 256];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        long_graph.render_offline_block(last_start_sample, &mut long_on);
        long_graph.render_offline_block(note_off_sample, &mut long_off);
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);

    reference_graph.render_offline_block(last_start_sample, &mut reference_on);
    reference_graph.render_offline_block(note_off_sample, &mut reference_off);
    assert_samples_bit_exact(&long_on, &reference_on);
    assert_samples_bit_exact(&long_off, &reference_off);
    assert!(long_on.iter().any(|sample| *sample != 0.0));
}

#[test]
fn midi_builtin_synth_chases_when_playback_starts_mid_note() {
    let track = midi_synth_track(
        7_120,
        vec![midi_clip(
            7_121,
            0,
            1_920_000,
            vec![midi_note(0, 1_920_000, 60, 100)],
        )],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let graph = GraphCompiler::new()
        .compile(&project, &HashMap::new(), 0)
        .unwrap();
    let mut output = [0.0_f32; 512];

    graph.render_offline_block(24_000, &mut output);

    assert!(output.iter().any(|sample| *sample != 0.0));
}

#[test]
fn midi_note_chase_engine_setting_defaults_on_and_can_be_disabled() {
    let track = midi_synth_track(
        7_122,
        vec![midi_clip(
            7_123,
            0,
            1_920_000,
            vec![midi_note(0, 1_920_000, 60, 100)],
        )],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[]);
    let mut service = build_service(project, HashMap::new());
    let transport = service.transport();
    assert!(transport.note_chase_enabled());
    transport.set_note_chase_enabled(false);
    transport.seek(24_000);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 512];
    rt.process(&mut output);
    assert!(output.iter().all(|sample| *sample == 0.0));
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn pdc_resolve_during_callback_path_is_allocation_free() {
    let media = media_id(7_058);
    let source = [0.5_f32; 256];
    let dry = audio_track(
        7_058,
        vec![audio_clip(7_058, media, 0, 0, 256)],
        TrackMixState::default(),
    );
    let delayed = Track::from_parts(
        track_id(7_059),
        TrackKind::Audio,
        "PDC allocation gate",
        vec![audio_clip(7_059, media, 0, 0, 256)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(7_060)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "test.latency".to_owned(),
            },
            "latency-slot",
            64,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let media = media_map(&[(media, 1, &source)]);
    let project = build_project(vec![dry, delayed], &[media_id(7_058)]);
    let graph = GraphCompiler::new().compile(&project, &media, 0).unwrap();
    let mut output = [0.0_f32; 256];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        graph.render_offline_block(0, &mut output);
        graph.resolve_pdc();
        graph.render_offline_block(128, &mut output);
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
}

#[test]
fn pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free() {
    let media = media_id(7_078);
    let source = [0.5_f32; 256];
    let dry = audio_track(
        7_078,
        vec![audio_clip(7_078, media, 0, 0, 256)],
        TrackMixState::default(),
    );
    let delayed_sandbox = Track::from_parts(
        track_id(7_079),
        TrackKind::Audio,
        "PDC sandbox allocation gate",
        vec![audio_clip(7_079, media, 0, 0, 256)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(7_080)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".to_owned(),
            },
            "sandbox-slot",
            5000,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let media = media_map(&[(media, 1, &source)]);
    let project = build_project(vec![dry, delayed_sandbox], &[media_id(7_078)]);
    let graph = GraphCompiler::new().compile(&project, &media, 0).unwrap();
    let mut output = [0.0_f32; 256];

    let health = graph.plugin_health();
    assert_eq!(health.len(), 1);
    assert!(health[0].latency_clamped);
    assert_eq!(health[0].raw_latency, 5000);

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        graph.render_offline_block(0, &mut output);
        graph.resolve_pdc();
        graph.render_offline_block(128, &mut output);
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
}

#[test]
fn automation_is_sample_accurate_and_overrides_the_manual_parameter() {
    let media = media_id(709);
    let source = [0.1_f32; 4];
    let track = audio_track(
        709,
        vec![audio_clip(709, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let instance = InstanceId::from_uuid(Uuid::from_u128(710));
    let target = format!("{}:makeup_gain_db", instance.as_uuid());
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Automate compressor makeup",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: track_id(709),
                    instance,
                    plugin_id: "builtin:float.comp".to_owned(),
                    at: 0,
                }),
                Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "makeup_gain_db".to_owned(),
                    value: -6.0,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target,
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(3).unwrap(),
                    },
                    value: 6.0,
                    curve: None,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32),
        )
        .with_confirmation(true),
    )
    .unwrap();
    let service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 64).unwrap();
    let offline = service.render_current(0, 4).unwrap();
    let left: Vec<_> = offline
        .samples
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| frame[0])
        .collect();
    assert_eq!(left[0].to_bits(), 0.1_f32.to_bits());
    assert!(left.windows(2).all(|window| window[1] > window[0]));
    let (rt, service) = render(service, 0, 1, 4);
    assert_samples_bit_exact(&rt, &offline.samples);
    service.shutdown().unwrap();
}

#[test]
fn track_fader_and_pan_automation_change_rendered_mix_sample_by_sample() {
    let media = media_id(7_067);
    let source = [1.0_f32; 4];
    let track = audio_track(
        7_067,
        vec![audio_clip(7_067, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let fader_target = format!("track:{}:fader", track_id(7_067).as_uuid());
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Automate track fader",
            vec![
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: fader_target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: -12.0,
                    curve: None,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: fader_target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(3).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
                Command::SetAutomationCurve(SetAutomationCurve {
                    target: fader_target,
                    point_index: 0,
                    expected: None,
                    curve: CurveShape::Bezier { tension: 0.5 },
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
        ),
    )
    .unwrap();
    let media = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(bus.project(), &media, 0)
        .unwrap();
    let mut fader_output = [0.0_f32; 8];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| graph.render_offline_block(0, &mut fader_output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    let fader_left = fader_output
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| frame[0])
        .collect::<Vec<_>>();
    assert!(fader_left.windows(2).all(|window| window[1] > window[0]));
    assert!((fader_left[0] - 10.0_f32.powf(-12.0 / 20.0)).abs() < 1.0e-6);
    assert_eq!(fader_left[3].to_bits(), 1.0_f32.to_bits());

    let track = audio_track(
        7_068,
        vec![audio_clip(7_068, media_id(7_068), 0, 0, 4)],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media_id(7_068)]);
    let pan_target = format!("track:{}:pan", track_id(7_068).as_uuid());
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Automate track pan",
            vec![
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: pan_target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: -1.0,
                    curve: None,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: pan_target,
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(3).unwrap(),
                    },
                    value: 1.0,
                    curve: None,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(2),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
        ),
    )
    .unwrap();
    let pan_media = media_map(&[(media_id(7_068), 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(bus.project(), &pan_media, 0)
        .unwrap();
    let mut pan_output = [0.0_f32; 8];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| graph.render_offline_block(0, &mut pan_output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    let frames = pan_output.as_chunks::<2>().0.iter().collect::<Vec<_>>();
    assert_eq!(frames[0][0].to_bits(), 1.0_f32.to_bits());
    assert_eq!(frames[0][1].to_bits(), 0.0_f32.to_bits());
    assert_eq!(frames[3][0].to_bits(), 0.0_f32.to_bits());
    assert_eq!(frames[3][1].to_bits(), 1.0_f32.to_bits());
    assert!(frames.windows(2).all(|window| window[1][0] <= window[0][0]));
    assert!(frames.windows(2).all(|window| window[1][1] >= window[0][1]));
    assert!(frames[2][0] < frames[1][0]);
    assert!(frames[1][1] > frames[0][1]);
}

#[test]
fn automation_preview_rejects_cleared_lane_without_runtime_write() {
    let media = media_id(719);
    let source = [0.1_f32; 4];
    let track = audio_track(
        719,
        vec![audio_clip(719, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let target = format!("track:{}:fader", track_id(719).as_uuid());
    let mut bus = CommandBus::new(build_project(vec![track], &[media]));
    bus.apply_batch(
        Batch::new(
            "Create and clear lane",
            vec![
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
                Command::ClearAutomation(float_core::ClearAutomation {
                    target,
                    range: None,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32),
        )
        .with_confirmation(true),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 16).unwrap();
    let snapshot = service.snapshot();
    let lane = &snapshot.project().tracks()[0].automation()[0];
    assert!(lane.points().is_empty());
    let target = lane.target().clone();
    assert!(
        !service
            .preview_automation_value(target.clone(), 12.0, false)
            .unwrap()
    );
    assert!(
        !service
            .preview_automation_value(target, 12.0, true)
            .unwrap()
    );
    let (audio, service) = render(service, 0, 1, 4);
    assert!(
        audio
            .iter()
            .all(|sample| sample.to_bits() == 0.1_f32.to_bits())
    );
    service.shutdown().unwrap();
}

#[test]
fn automation_touch_latch_and_suspend_follow_lane_priority() {
    let media = media_id(711);
    let source = [0.1_f32; 4];
    let track = audio_track(
        711,
        vec![audio_clip(711, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let instance = InstanceId::from_uuid(Uuid::from_u128(712));
    let target = format!("{}:makeup_gain_db", instance.as_uuid());
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Create constant automation",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: track_id(711),
                    instance,
                    plugin_id: "builtin:float.comp".to_owned(),
                    at: 0,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target,
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
        ),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 16).unwrap();
    let automation_target = service.snapshot().project().tracks()[0].automation()[0]
        .target()
        .clone();
    assert!(
        service
            .preview_automation_value(automation_target.clone(), 6.0, false)
            .unwrap()
    );
    assert!(
        service
            .preview_automation_value(automation_target, 0.0, true)
            .unwrap()
    );
    for (sample_offset, value, write) in [
        (0, -6.0, AutomationWrite::Suspend),
        (1, 0.0, AutomationWrite::Resume),
        (2, 6.0, AutomationWrite::Touch),
        (3, 0.0, AutomationWrite::TouchEnd),
    ] {
        service
            .event_sender()
            .send(
                4,
                BlockEvent {
                    sample_offset,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::CompressorMakeupGainDb,
                        value,
                        write,
                    },
                },
            )
            .unwrap();
    }
    let (touch, service) = render(service, 0, 1, 4);
    let touch_left: Vec<_> = touch
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| frame[0])
        .collect();
    assert!(touch_left[0] < 0.1);
    assert_eq!(touch_left[1].to_bits(), 0.1_f32.to_bits());
    assert!(touch_left[2] > 0.1);
    assert_eq!(touch_left[3].to_bits(), 0.1_f32.to_bits());
    service.shutdown().unwrap();

    let track = audio_track(
        711,
        vec![audio_clip(713, media, 0, 0, 4)],
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Create latch automation",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: track_id(711),
                    instance,
                    plugin_id: "builtin:float.comp".to_owned(),
                    at: 0,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: format!("{}:makeup_gain_db", instance.as_uuid()),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(2),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
        ),
    )
    .unwrap();
    let mut service = EngineService::new(bus, media_map(&[(media, 1, &source)]), 16).unwrap();
    for (sample_offset, write) in [(1, AutomationWrite::Latch), (2, AutomationWrite::LatchEnd)] {
        service
            .event_sender()
            .send(
                4,
                BlockEvent {
                    sample_offset,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::CompressorMakeupGainDb,
                        value: 6.0,
                        write,
                    },
                },
            )
            .unwrap();
    }
    let (latch, service) = render(service, 0, 1, 4);
    let latch_left: Vec<_> = latch
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| frame[0])
        .collect();
    assert_eq!(latch_left[0].to_bits(), 0.1_f32.to_bits());
    assert!(latch_left[1] > 0.1);
    assert_eq!(latch_left[2].to_bits(), latch_left[1].to_bits());
    assert_eq!(latch_left[3].to_bits(), latch_left[1].to_bits());
    service.shutdown().unwrap();
}

#[test]
fn preset_load_graph_swaps_and_undo_restores_state_ref_audio() {
    let temp = tempfile::tempdir().unwrap();
    let media = media_id(714);
    let source = [0.1_f32; 4];
    let instance = InstanceId::from_uuid(Uuid::from_u128(715));
    let track = Track::from_parts(
        track_id(714),
        TrackKind::Audio,
        "Preset graph swap",
        vec![audio_clip(714, media, 0, 0, 4)],
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".to_owned(),
            },
            "preset-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);

    let mut preset = BuiltInBackend
        .instantiate(
            &RuntimePluginId {
                backend: BackendKind::BuiltIn,
                id: "float.comp".to_owned(),
            },
            SAMPLE_RATE,
        )
        .unwrap();
    preset.set_parameter("makeup_gain_db", 6.0).unwrap();
    let state = preset.save_state().unwrap();
    let state_ref = float_persist::store_plugin_state(temp.path(), &state).unwrap();

    let mut service = EngineService::new_with_project_dir(
        CommandBus::new(project),
        media_map(&[(media, 1, &source)]),
        16,
        temp.path(),
    )
    .unwrap();
    let transport = service.transport();
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 4), rt.into_callback())
        .unwrap();
    let mut dry = [0.0; 8];
    stream.process_block(&mut dry).unwrap();
    assert_eq!(dry[0].to_bits(), 0.1_f32.to_bits());

    service
        .apply_batch(
            Batch::new(
                "Load compressor preset",
                vec![Command::LoadPluginPreset(LoadPluginPreset {
                    instance,
                    preset_ref: state_ref.hash.clone(),
                    clear_parameter_overrides: false,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    transport.seek(0);
    let mut wet = [0.0; 8];
    stream.process_block(&mut wet).unwrap();
    assert!(wet[0] > dry[0]);
    assert_eq!(
        service.project().tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .hash,
        state_ref.hash
    );

    service
        .undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            false,
        )
        .unwrap();
    transport.seek(0);
    let mut restored = [0.0; 8];
    stream.process_block(&mut restored).unwrap();
    assert_samples_bit_exact(&restored, &dry);
    assert!(
        service.project().tracks()[0].chain()[0]
            .state_ref()
            .is_none()
    );
    drop(stream);
    service.collect_retired();
    let metrics = service.shutdown().unwrap();
    assert_eq!(metrics.graph_swaps, 2);
    assert_eq!(metrics.graphs_retired, 3);
}

fn render(
    mut service: EngineService,
    seek: u64,
    blocks: usize,
    block_size: u32,
) -> (Vec<f32>, EngineService) {
    let transport = service.transport();
    transport.seek(seek);
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut backend = NullBackend::new();
    let mut stream = backend
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, block_size),
            rt.into_callback(),
        )
        .unwrap();
    let mut output = vec![0.0; blocks * block_size as usize * 2];
    stream.process_blocks(&mut output).unwrap();
    drop(stream);
    (output, service)
}

fn render_sandbox(
    mut service: EngineService,
    seek: u64,
    blocks: usize,
    block_size: u32,
) -> (Vec<f32>, EngineService) {
    let transport = service.transport();
    transport.seek(seek);
    transport.play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(SAMPLE_RATE, block_size),
            rt.into_callback(),
        )
        .unwrap();
    let block_samples = block_size as usize * 2;
    let mut output = vec![0.0; blocks * block_samples];
    for (index, block) in output.chunks_mut(block_samples).enumerate() {
        stream.process_block(block).unwrap();
        if index + 1 < blocks {
            // NullBackend normally calls blocks back-to-back. A real audio backend
            // leaves one callback period for the sandbox child to publish the
            // preceding fixed-latency block.
            thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    drop(stream);
    (output, service)
}

fn stereo(samples: &[f32]) -> Vec<f32> {
    samples
        .iter()
        .flat_map(|sample| [*sample, *sample])
        .collect()
}

fn assert_samples_bit_exact(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "sample {index} differs: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn assert_tolerance(expected: &[f32], actual: &[f32]) {
    assert_error_within(expected, actual, 1.0e-6, 1.0e-7);
}

fn assert_error_within(expected: &[f32], actual: &[f32], peak_limit: f32, rms_limit: f64) {
    let peak = expected
        .iter()
        .zip(actual)
        .map(|(left, right)| (left - right).abs())
        .fold(0.0_f32, f32::max);
    let rms = (expected
        .iter()
        .zip(actual)
        .map(|(left, right)| {
            let error = f64::from(left - right);
            error * error
        })
        .sum::<f64>()
        / expected.len() as f64)
        .sqrt();
    assert!(peak <= peak_limit, "peak error {peak}");
    assert!(rms <= rms_limit, "RMS error {rms}");
}

#[test]
fn clip_placement_is_exact_across_block_boundaries() {
    let id = media_id(10);
    let source = [0.25, -0.5, 0.75, 1.0, -1.0];
    let project = build_project(
        vec![audio_track(
            20,
            vec![audio_clip(30, id, 3, 0, source.len() as i64)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let (output, service) = render(
        build_service(project, media_map(&[(id, 1, &source)])),
        0,
        3,
        4,
    );
    let mut expected = stereo(&[0.0, 0.0, 0.0]);
    expected.extend(stereo(&source));
    expected.extend(stereo(&[0.0, 0.0, 0.0, 0.0]));
    assert_samples_bit_exact(&output, &expected);
    service.shutdown().unwrap();
}

#[test]
fn seek_into_clip_starts_at_matching_source_sample() {
    let id = media_id(11);
    let source = [10.0, 11.0, 12.0, 13.0, 14.0, 15.0];
    let project = build_project(
        vec![audio_track(
            21,
            vec![audio_clip(31, id, 4, 1, 4)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let (output, service) = render(
        build_service(project, media_map(&[(id, 1, &source)])),
        6,
        1,
        4,
    );
    assert_samples_bit_exact(&output, &stereo(&[13.0, 14.0, 0.0, 0.0]));
    service.shutdown().unwrap();
}

#[test]
fn multiple_non_overlapping_clips_are_exact() {
    let first_id = media_id(12);
    let second_id = media_id(13);
    let first = [1.0, 2.0];
    let second = [-3.0, -4.0];
    let project = build_project(
        vec![audio_track(
            22,
            vec![
                audio_clip(32, first_id, 1, 0, 2),
                audio_clip(33, second_id, 5, 0, 2),
            ],
            TrackMixState::default(),
        )],
        &[first_id, second_id],
    );
    let (output, service) = render(
        build_service(
            project,
            media_map(&[(first_id, 1, &first), (second_id, 1, &second)]),
        ),
        0,
        2,
        4,
    );
    assert_samples_bit_exact(
        &output,
        &stereo(&[0.0, 1.0, 2.0, 0.0, 0.0, -3.0, -4.0, 0.0]),
    );
    service.shutdown().unwrap();
}

#[test]
fn zero_db_gain_is_bit_exact() {
    let id = media_id(14);
    let source = [0.125, -0.25, 0.5, -1.0, 0.75, 0.25, -0.5, 1.0];
    let project = build_project(
        vec![audio_track(
            23,
            vec![audio_clip(34, id, 0, 0, 4)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let (output, service) = render(
        build_service(project, media_map(&[(id, 2, &source)])),
        0,
        1,
        4,
    );
    assert_samples_bit_exact(&output, &source);
    service.shutdown().unwrap();
}

#[test]
fn mute_and_solo_routing_are_bit_exact() {
    let first_id = media_id(15);
    let second_id = media_id(16);
    let first = [1.0, 2.0, 3.0, 4.0];
    let second = [10.0, 20.0, 30.0, 40.0];
    let solo_mix = TrackMixState {
        solo: true,
        ..TrackMixState::default()
    };
    let project = build_project(
        vec![
            audio_track(
                24,
                vec![audio_clip(35, first_id, 0, 0, 4)],
                TrackMixState::default(),
            ),
            audio_track(25, vec![audio_clip(36, second_id, 0, 0, 4)], solo_mix),
        ],
        &[first_id, second_id],
    );
    let (output, service) = render(
        build_service(
            project,
            media_map(&[(first_id, 1, &first), (second_id, 1, &second)]),
        ),
        0,
        1,
        4,
    );
    assert_samples_bit_exact(&output, &stereo(&second));
    service.shutdown().unwrap();

    let muted = TrackMixState {
        mute: true,
        ..TrackMixState::default()
    };
    let project = build_project(
        vec![audio_track(
            26,
            vec![audio_clip(37, first_id, 0, 0, 4)],
            muted,
        )],
        &[first_id],
    );
    let (output, service) = render(
        build_service(project, media_map(&[(first_id, 1, &first)])),
        0,
        1,
        4,
    );
    assert_samples_bit_exact(&output, &[0.0; 8]);
    service.shutdown().unwrap();
}

#[test]
fn set_param_event_applies_at_exact_block_offset_and_boundaries() {
    let id = media_id(17);
    let source = [1.0, 2.0, 3.0, 4.0];
    let track = track_id(27);
    let project = build_project(
        vec![audio_track(
            27,
            vec![audio_clip(38, id, 0, 0, 4)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service
        .event_sender()
        .send(
            4,
            BlockEvent {
                sample_offset: 2,
                event: RtEvent::SetParam {
                    track,
                    parameter: RtTrackParameter::Pan,
                    value: 1.0,
                    write: None,
                },
            },
        )
        .unwrap();
    let (output, service) = render(service, 0, 1, 4);
    assert_eq!(output, vec![1.0, 1.0, 2.0, 2.0, 0.0, 3.0, 0.0, 4.0]);
    service.shutdown().unwrap();

    let project = build_project(
        vec![audio_track(
            27,
            vec![audio_clip(39, id, 0, 0, 4)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service
        .event_sender()
        .send(
            4,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetParam {
                    track,
                    parameter: RtTrackParameter::Pan,
                    value: -1.0,
                    write: None,
                },
            },
        )
        .unwrap();
    service
        .event_sender()
        .send(
            4,
            BlockEvent {
                sample_offset: 3,
                event: RtEvent::SetParam {
                    track,
                    parameter: RtTrackParameter::Pan,
                    value: 1.0,
                    write: None,
                },
            },
        )
        .unwrap();
    assert!(
        service
            .event_sender()
            .send(
                4,
                BlockEvent {
                    sample_offset: 4,
                    event: RtEvent::SetParam {
                        track,
                        parameter: RtTrackParameter::Pan,
                        value: 0.0,
                        write: None,
                    },
                },
            )
            .is_err()
    );
    let (output, service) = render(service, 0, 1, 4);
    assert_eq!(output, vec![1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 0.0, 4.0]);
    service.shutdown().unwrap();
}

#[test]
fn full_event_queue_coalesces_to_latest_set_param_without_allocating() {
    let id = media_id(171);
    let source = [1.0, 2.0, 3.0, 4.0];
    let track = track_id(271);
    let project = build_project(
        vec![audio_track(
            271,
            vec![audio_clip(381, id, 0, 0, 4)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service =
        EngineService::new(CommandBus::new(project), media_map(&[(id, 1, &source)]), 1).unwrap();
    for (offset, value) in [(0, -1.0), (2, 1.0), (2, 0.0)] {
        service
            .event_sender()
            .send(
                4,
                BlockEvent {
                    sample_offset: offset,
                    event: RtEvent::SetParam {
                        track,
                        parameter: RtTrackParameter::Pan,
                        value,
                        write: None,
                    },
                },
            )
            .unwrap();
    }
    let (output, service) = render(service, 0, 1, 4);
    assert_eq!(output, vec![1.0, 0.0, 2.0, 0.0, 3.0, 3.0, 4.0, 4.0]);
    service.shutdown().unwrap();
}

#[test]
fn null_backend_callback_loop_is_allocation_free() {
    let id = media_id(18);
    let source = [0.25; 128];
    let project = build_project(
        vec![audio_track(
            28,
            vec![audio_clip(40, id, 0, 0, 128)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..256 {
            stream.process_block(&mut output).unwrap();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

fn worker_pool_project() -> (Project, PlaybackMedia) {
    let left_media = media_id(8_100);
    let right_media = media_id(8_101);
    let left_source = [0.125_f32, 0.25, 0.375, 0.5, -0.125, -0.25, -0.375, -0.5];
    let right_source = [0.5_f32, 0.375, 0.25, 0.125, -0.5, -0.375, -0.25, -0.125];
    let left = Track::from_parts(
        track_id(8_100),
        TrackKind::Audio,
        "Worker left",
        vec![audio_clip(8_100, left_media, 0, 0, 8)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(-0.25).unwrap(),
            ..TrackMixState::default()
        },
    );
    let right = Track::from_parts(
        track_id(8_101),
        TrackKind::Audio,
        "Worker right",
        vec![audio_clip(8_101, right_media, 0, 0, 8)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(0.5).unwrap(),
            volume: Db::new(-6.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    (
        build_project(vec![left, right], &[left_media, right_media]),
        media_map(&[
            (left_media, 1, &left_source),
            (right_media, 1, &right_source),
        ]),
    )
}

fn render_with_worker_count(workers: usize) -> Vec<f32> {
    let (project, media) = worker_pool_project();
    let mut service = build_service(project, media);
    service.transport().play();
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(workers, 8, 8, 1_000_000))
        .unwrap();
    let mut output = vec![0.0; 16];
    rt.process(&mut output);
    drop(rt);
    service.shutdown().unwrap();
    output
}

#[test]
fn worker_pool_parallel_render_is_bit_exact_with_sequential_for_1_to_n_workers() {
    let (project, media) = worker_pool_project();
    let graph = GraphCompiler::new().compile(&project, &media, 0).unwrap();
    let mut sequential = vec![0.0; 16];
    graph.render_offline_block(0, &mut sequential);

    for workers in 1..=4 {
        let parallel = render_with_worker_count(workers);
        assert_samples_bit_exact(&parallel, &sequential);
    }
}

#[test]
fn worker_pool_deadline_miss_falls_back_to_previous_complete_buffer_and_counts_xrun() {
    let (project, media) = worker_pool_project();
    let mut service = build_service(project, media);
    service.transport().play();
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 8, 8, 1_000_000))
        .unwrap();
    let mut first = vec![0.0; 16];
    rt.process(&mut first);
    assert_eq!(rt.xrun_count(), 0);

    rt.force_next_worker_pool_miss_for_test();
    let mut fallback = vec![0.0; 16];
    rt.process(&mut fallback);
    assert_samples_bit_exact(&fallback, &first);
    assert_eq!(rt.xrun_count(), 1);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn worker_pool_generation_mismatch_is_an_xrun_and_recovers_on_the_next_block() {
    let (project, media) = worker_pool_project();
    let mut service = build_service(project, media);
    service.transport().play();
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 8, 8, 1_000_000))
        .unwrap();
    // Worker-only mode: nobody renders the mismatching job, so it is cancelled.
    rt.set_worker_pool_rt_participation_for_test(false);
    let mut first = vec![0.0; 16];
    rt.process(&mut first);
    assert_eq!(rt.xrun_count(), 0);

    rt.force_next_worker_pool_generation_mismatch_for_test();
    let mut fallback = vec![0.0; 16];
    rt.process(&mut fallback);
    assert_samples_bit_exact(&fallback, &first);
    assert_eq!(rt.xrun_count(), 1);

    let mut recovered = vec![0.0; 16];
    rt.process(&mut recovered);
    assert_eq!(rt.xrun_count(), 1);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn worker_pool_generation_mismatch_is_rendered_by_the_callback_thread_without_xrun() {
    let (project, media) = worker_pool_project();
    let graph = GraphCompiler::new().compile(&project, &media, 0).unwrap();
    let mut expected = vec![0.0; 32];
    graph.render_offline_block(0, &mut expected[..16]);
    graph.render_offline_block(8, &mut expected[16..]);
    let mut service = build_service(project, media);
    service.transport().play();
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 8, 8, 1_000_000))
        .unwrap();
    let mut actual = vec![0.0; 32];
    rt.process(&mut actual[..16]);
    rt.force_next_worker_pool_generation_mismatch_for_test();
    rt.process(&mut actual[16..]);
    assert_samples_bit_exact(&actual, &expected);
    assert_eq!(rt.xrun_count(), 0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn worker_pool_callback_path_is_allocation_free() {
    let (project, media) = worker_pool_project();
    let mut service = build_service(project, media);
    service.transport().play();
    let rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 8, 8, 1_000_000))
        .unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 8), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 16];

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for _ in 0..256 {
            stream.process_block(&mut output).unwrap();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn tempo_change_musical_clip_start_and_stretched_worker_path_are_sample_exact_and_rt_safe() {
    let media = media_id(53_000);
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0)
        .unwrap()
        .add_change(
            float_core::TempoChangeId::from_uuid(Uuid::from_u128(53_001)),
            BeatTick::new(4 * float_core::TICKS_PER_QUARTER).unwrap(),
            60.0,
        )
        .unwrap();
    let source_len = 24_000_i64;
    let clip = Clip::new(
        clip_id(53_002),
        ClipPlacement::Musical {
            start: BeatTick::new(5 * float_core::TICKS_PER_QUARTER).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
        },
        ClipContent::Audio(
            AudioClipContent::new(
                media,
                SampleTime::ZERO,
                source_len,
                StretchMode::FitMusicalLength,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        ProjectMeta::new(
            2,
            project_id(53_003),
            SAMPLE_RATE,
            tempo_map,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![audio_track(53_004, vec![clip], TrackMixState::default())],
        MixerState::default(),
        vec![media_asset(media)],
    )
    .unwrap();
    let source = vec![0.25_f32; source_len as usize];
    let playback = media_map(&[(media, 1, &source)]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 0)
        .unwrap();
    let mut boundary = [0.0_f32; 6];
    graph.render_offline_block(143_999, &mut boundary);
    assert_eq!(
        boundary[0], 0.0,
        "musical clip must be silent before its analytic start"
    );
    assert!(
        boundary[2] > 0.0,
        "5 beats cross 120→60 BPM and start at sample 144000"
    );

    let mut service = build_service(project, playback);
    service.transport().seek(144_000);
    service.transport().play();
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 256, 128, 1_000_000))
        .unwrap();
    let mut output = [0.0_f32; 256];
    let mut elapsed = [0_u128; 128];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for duration in &mut elapsed {
            let started = Instant::now();
            rt.process(&mut output);
            *duration = started.elapsed().as_nanos();
        }
    });
    elapsed.sort_unstable();
    let p99_ns = elapsed[126];
    eprintln!(
        "tempo_stretch_worker callbacks=128 p99_ns={p99_ns} xruns={} allocations={}",
        rt.xrun_count(),
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(rt.xrun_count(), 0);
    // 128 frames at 48 kHz allow 2.67 ms; keep a generous CI-safe gate below 4x deadline.
    assert!(p99_ns < 10_666_667, "worker callback p99 {p99_ns} ns");
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn worker_pool_graph_swap_stress_remains_allocation_free_on_rt_thread() {
    let id = media_id(8_200);
    let source = [0.5; 128];
    let project = build_project(
        vec![audio_track(
            8_200,
            vec![audio_clip(8_200, id, 0, 0, 128)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let rt_running = Arc::clone(&running);
    let rt_thread = thread::spawn(move || {
        let mut output = [0.0; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            while rt_running.load(Ordering::Acquire) {
                stream.process_block(&mut output).unwrap();
            }
        });
        (stream, assert_no_alloc::violation_count())
    });

    for _ in 0..128 {
        service.reinstantiate_plugins().unwrap();
    }
    running.store(false, Ordering::Release);
    let (stream, allocation_violations) = rt_thread.join().unwrap();
    assert_eq!(allocation_violations, 0);
    drop(stream);
    for _ in 0..8 {
        service.collect_retired();
    }
    let metrics = service.shutdown().unwrap();
    assert_eq!(metrics.graph_swaps, 128);
    assert_eq!(metrics.graphs_retired, 129);
}

#[test]
fn graph_swap_stress_remains_allocation_free_on_rt_thread() {
    let id = media_id(19);
    let source = [0.5; 128];
    let project = build_project(
        vec![audio_track(
            29,
            vec![audio_clip(41, id, 0, 0, 128)],
            TrackMixState::default(),
        )],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let running = Arc::new(AtomicBool::new(true));
    let rt_running = Arc::clone(&running);
    let rt_thread = thread::spawn(move || {
        let mut output = [0.0; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            while rt_running.load(Ordering::Acquire) {
                stream.process_block(&mut output).unwrap();
            }
        });
        (stream, assert_no_alloc::violation_count())
    });

    for _ in 0..500 {
        service.reinstantiate_plugins().unwrap();
    }
    running.store(false, Ordering::Release);
    let (stream, allocation_violations) = rt_thread.join().unwrap();
    assert_eq!(allocation_violations, 0);
    drop(stream);
    for _ in 0..8 {
        service.collect_retired();
    }
    let metrics = service.shutdown().unwrap();
    assert_eq!(metrics.graph_swaps, 500);
    assert_eq!(metrics.graphs_retired, 501);
}

#[test]
fn rt_block_time_distribution_is_reported() {
    let id = media_id(20);
    let source = vec![0.125; 128 * 10_000];
    let track = Track::from_parts(
        track_id(30),
        TrackKind::Audio,
        "RT effect benchmark",
        vec![audio_clip(42, id, 0, 0, source.len() as i64)],
        vec![
            EffectInstance::new(
                InstanceId::from_uuid(Uuid::from_u128(720)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "benchmark-eq",
                0,
            ),
            EffectInstance::new(
                InstanceId::from_uuid(Uuid::from_u128(721)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.comp".to_owned(),
                },
                "benchmark-comp",
                0,
            ),
        ],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[id]);
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];
    let mut durations = Vec::with_capacity(10_000);
    assert_no_alloc::reset_violation_count();
    for _ in 0..10_000 {
        let started = Instant::now();
        assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
        durations.push(started.elapsed().as_nanos() as u64);
        std::hint::black_box(&output);
    }
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    println!(
        "phase3_rt effects=eq+comp block_frames=128 iterations=10000 median_ns={median} p99_ns={p99} max_ns={max} allocation_violations={}",
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn reverb_rt_block_time_distribution_is_reported() {
    let id = media_id(723);
    let source = vec![0.125; 128 * 10_000];
    let track = Track::from_parts(
        track_id(31),
        TrackKind::Audio,
        "RT reverb benchmark",
        vec![audio_clip(43, id, 0, 0, source.len() as i64)],
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(724)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.reverb".to_owned(),
            },
            "benchmark-reverb",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[id]);
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];
    let mut durations = Vec::with_capacity(10_000);
    assert_no_alloc::reset_violation_count();
    for _ in 0..10_000 {
        let started = Instant::now();
        assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
        durations.push(started.elapsed().as_nanos() as u64);
        std::hint::black_box(&output);
    }
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    let budget_ns = u64::from(128_u32) * 1_000_000_000 / u64::from(SAMPLE_RATE);
    let realtime_ratio = median as f64 / budget_ns as f64;
    let runtime = service.runtime_metrics();
    println!(
        "phase3_rt effects=reverb block_frames=128 iterations=10000 median_ns={median} p99_ns={p99} max_ns={max} budget_ns={budget_ns} realtime_ratio={realtime_ratio:.6} callback_median_ns={} callback_p99_ns={} callback_worst_ns={} xruns={} allocation_violations={}",
        runtime.callback_median_ns,
        runtime.callback_p99_ns,
        runtime.callback_worst_ns,
        runtime.xrun_count,
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn sixty_four_track_effect_project_is_measured() {
    let id = media_id(722);
    let source = vec![0.001; 128 * 1_000];
    let tracks = (0..64)
        .map(|index| {
            Track::from_parts(
                track_id(10_000 + index),
                TrackKind::Audio,
                format!("64 track {index}"),
                vec![audio_clip(20_000 + index, id, 0, 0, source.len() as i64)],
                vec![
                    EffectInstance::new(
                        InstanceId::from_uuid(Uuid::from_u128(30_000 + index * 2)),
                        PluginId {
                            backend: PluginBackendKind::BuiltIn,
                            id: "float.eq".to_owned(),
                        },
                        format!("eq-{index}"),
                        0,
                    ),
                    EffectInstance::new(
                        InstanceId::from_uuid(Uuid::from_u128(30_001 + index * 2)),
                        PluginId {
                            backend: PluginBackendKind::BuiltIn,
                            id: "float.comp".to_owned(),
                        },
                        format!("comp-{index}"),
                        0,
                    ),
                ],
                Vec::new(),
                TrackMixState::default(),
            )
        })
        .collect();
    let project = build_project(tracks, &[id]);
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];
    let mut durations = Vec::with_capacity(1_000);
    assert_no_alloc::reset_violation_count();
    for _ in 0..1_000 {
        let started = Instant::now();
        assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
        durations.push(started.elapsed().as_nanos() as u64);
        std::hint::black_box(&output);
    }
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    let average = durations
        .iter()
        .map(|value| u128::from(*value))
        .sum::<u128>()
        / 1_000;
    println!(
        "phase3_64_track tracks=64 effects_per_track=2 blocks=1000 avg_block_ns={average} median_ns={median} p99_ns={p99} max_ns={max} allocation_violations={}",
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "release-only retained CLAP measurement"]
fn retained_clap_rt_block_time_distribution_is_reported() {
    measure_retained_clap_tracks(1, 10_000);
}

#[test]
#[ignore = "release-only retained CLAP measurement"]
fn retained_clap_sixty_four_track_project_is_measured() {
    measure_retained_clap_tracks(64, 1_000);
}

fn measure_retained_clap_tracks(track_count: usize, blocks: usize) {
    if !require_self_clap_or_skip("measure_retained_clap_tracks") {
        return;
    }
    let id = media_id(40_000 + track_count as u128);
    let source = vec![0.001; 128 * blocks];
    let tracks = (0..track_count)
        .map(|index| {
            let index = index as u128;
            Track::from_parts(
                track_id(41_000 + index),
                TrackKind::Audio,
                format!("retained CLAP track {index}"),
                vec![audio_clip(42_000 + index, id, 0, 0, source.len() as i64)],
                vec![
                    EffectInstance::new(
                        InstanceId::from_uuid(Uuid::from_u128(43_000 + index * 2)),
                        PluginId {
                            backend: PluginBackendKind::Clap,
                            id: "dev.floatdaw.self-eq".to_owned(),
                        },
                        format!("clap-eq-{index}"),
                        0,
                    ),
                    EffectInstance::new(
                        InstanceId::from_uuid(Uuid::from_u128(43_001 + index * 2)),
                        PluginId {
                            backend: PluginBackendKind::Clap,
                            id: "dev.floatdaw.self-comp".to_owned(),
                        },
                        format!("clap-comp-{index}"),
                        0,
                    ),
                ],
                Vec::new(),
                TrackMixState::default(),
            )
        })
        .collect();
    let mut service = build_service(build_project(tracks, &[id]), media_map(&[(id, 1, &source)]));
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(SAMPLE_RATE, 128), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 256];
    let mut durations = Vec::with_capacity(blocks);
    assert_no_alloc::reset_violation_count();
    for _ in 0..blocks {
        let started = Instant::now();
        assert_no_alloc::assert_no_alloc(|| stream.process_block(&mut output).unwrap());
        durations.push(started.elapsed().as_nanos() as u64);
        std::hint::black_box(&output);
    }
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let p99 = durations[durations.len() * 99 / 100];
    let max = *durations.last().unwrap();
    let average = durations.iter().sum::<u64>() / durations.len() as u64;
    println!(
        "phase3_retained_clap tracks={track_count} effects_per_track=2 blocks={blocks} avg_block_ns={average} median_ns={median} p99_ns={p99} max_ns={max} allocation_violations={}",
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}

/// Phase 1: clip gain and edge fades shape the RT output sample-exactly.
#[test]
fn clip_gain_and_fades_shape_rt_output() {
    const CLIP_LEN: usize = 64;
    const FADE_LEN: usize = 16;
    let id = media_id(40);
    let source = vec![1.0f32; CLIP_LEN];
    let clip = Clip::new(
        clip_id(41),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(CLIP_LEN as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(id, SampleTime::ZERO, CLIP_LEN as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades {
            fade_in: Some(
                Fade::new(DurationValue::Samples(FADE_LEN as i64), FadeCurve::Linear).unwrap(),
            ),
            fade_out: Some(
                Fade::new(
                    DurationValue::Samples(FADE_LEN as i64),
                    FadeCurve::EqualPower,
                )
                .unwrap(),
            ),
        },
        Db::new(-6.0).unwrap(),
    )
    .unwrap();
    let project = build_project(
        vec![audio_track(42, vec![clip], TrackMixState::default())],
        &[id],
    );
    let service = build_service(project, media_map(&[(id, 1, &source)]));
    let (output, service) = render(service, 0, 1, CLIP_LEN as u32);

    let gain = 10.0f64.powf(-6.0 / 20.0) as f32;
    for frame in 0..CLIP_LEN {
        let mut fade = 1.0f32;
        if frame < FADE_LEN {
            fade *= frame as f32 / (FADE_LEN - 1) as f32;
        }
        let remaining = CLIP_LEN - frame;
        if remaining <= FADE_LEN {
            fade *= ((remaining - 1) as f32 / (FADE_LEN - 1) as f32 * std::f32::consts::FRAC_PI_2)
                .sin();
        }
        let expected = 1.0f32 * (gain * fade);
        assert!(
            (output[frame * 2] - expected).abs() <= 1e-6,
            "frame {frame}: got {} expected {expected}",
            output[frame * 2]
        );
        assert_eq!(output[frame * 2], output[frame * 2 + 1]);
    }
    service.shutdown().unwrap();
}

/// Task 0069: paired equal-power edges meet at exact overlap endpoints, keep
/// squared gain constant, and add no work-time allocation to the RT callback.
#[test]
fn clip_crossfade_is_smooth_equal_power_and_rt_allocation_free() {
    const CLIP_LEN: usize = 64;
    const OVERLAP: usize = 16;
    const RIGHT_START: usize = CLIP_LEN - OVERLAP;
    let left_media = media_id(69_001);
    let right_media = media_id(69_002);
    let left_source = [1.0_f32, 0.0]
        .into_iter()
        .cycle()
        .take(CLIP_LEN * 2)
        .collect::<Vec<_>>();
    let right_source = [0.0_f32, 1.0]
        .into_iter()
        .cycle()
        .take(CLIP_LEN * 2)
        .collect::<Vec<_>>();
    let track = audio_track(
        69_001,
        vec![
            audio_clip(69_001, left_media, 0, 0, CLIP_LEN as i64),
            audio_clip(69_002, right_media, RIGHT_START as i64, 0, CLIP_LEN as i64),
        ],
        TrackMixState::default(),
    );
    let mut bus = CommandBus::new(build_project(vec![track], &[left_media, right_media]));
    bus.apply_batch(
        Batch::new(
            "Set equal-power crossfade",
            vec![Command::SetCrossfade(SetCrossfade {
                track: track_id(69_001),
                left_clip: clip_id(69_001),
                right_clip: clip_id(69_002),
                len: DurationValue::Samples(OVERLAP as i64),
                curve: FadeCurve::EqualPower,
            })],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(69),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        ),
    )
    .unwrap();
    let project = bus.project().clone();
    let playback = media_map(&[
        (left_media, 2, left_source.as_slice()),
        (right_media, 2, right_source.as_slice()),
    ]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 69)
        .unwrap();
    let timeline_len = RIGHT_START + CLIP_LEN;
    let mut output = vec![0.0_f32; timeline_len * 2];
    graph.render_offline_block(0, &mut output);

    let frame = |index: usize| [output[index * 2], output[index * 2 + 1]];
    assert_eq!(frame(RIGHT_START - 1), [1.0, 0.0]);
    assert_eq!(frame(RIGHT_START), [1.0, 0.0]);
    assert!((frame(CLIP_LEN - 1)[0]).abs() <= 1.0e-6);
    assert!((frame(CLIP_LEN - 1)[1] - 1.0).abs() <= 1.0e-6);
    assert_eq!(frame(CLIP_LEN), [0.0, 1.0]);

    for index in RIGHT_START..CLIP_LEN {
        let [left, right] = frame(index);
        let power = left.mul_add(left, right * right);
        assert!(
            (power - 1.0).abs() <= 2.0e-6,
            "frame {index}: left={left}, right={right}, power={power}"
        );
        if index > RIGHT_START {
            let previous = frame(index - 1);
            assert!((left - previous[0]).abs() < 0.11);
            assert!((right - previous[1]).abs() < 0.11);
        }
    }

    let mut service = build_service(project, playback);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut rt_output = [0.0_f32; 256];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut rt_output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn test_loop_playback_wrap() {
    let id = media_id(999);
    let source: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let clip = audio_clip(1, id, 0, 0, 100);
    let project = build_project(
        vec![audio_track(2, vec![clip], TrackMixState::default())],
        &[id],
    );
    let mut service = build_service(project, media_map(&[(id, 1, &source)]));
    service
        .apply_batch(
            Batch::new(
                "Set project cycle",
                vec![Command::SetLoopRegion(SetLoopRegion {
                    enabled: true,
                    start_sample: 20,
                    end_sample: 60,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(64),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();

    // 再生位置40から、1ブロック(50フレーム)レンダーする
    let (output, service) = render(service, 40, 1, 50);

    // The source mapping remains exact on both sides of the wrap. The shared 15 ms
    // de-click ramp scales samples but does not shift the timeline.
    let ramp = (SAMPLE_RATE / 1_000 * 15) as f32;
    for frame in 0..20 {
        let source_sample = (40 + frame) as f32;
        let gain = (20 - frame) as f32 / ramp;
        let expected = source_sample * gain;
        assert!((output[frame * 2] - expected).abs() < 1e-6);
        assert_eq!(output[frame * 2], output[frame * 2 + 1]);
    }
    for frame in 20..50 {
        let source_sample = (20 + (frame - 20)) as f32;
        let fade_in = (frame - 20) as f32 / ramp;
        let fade_out = (40 - (frame - 20)) as f32 / ramp;
        let expected = source_sample * fade_in.min(fade_out);
        assert!((output[frame * 2] - expected).abs() < 1e-6);
        assert_eq!(output[frame * 2], output[frame * 2 + 1]);
    }

    // 再生位置が 50 になっていることを検証
    assert_eq!(service.transport().position(), 50);
    service.shutdown().unwrap();
}

#[test]
fn music_static_audio_cycle_crosses_callback_boundary() {
    let id = media_id(999);
    let source: Vec<f32> = (0..100)
        .flat_map(|i| [i as f32, -(i as f32) - 3.0])
        .collect();
    let master = track_id(3);
    let project = build_project_with_mixer(
        vec![
            audio_track(
                2,
                vec![audio_clip(1, id, 0, 0, 100)],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::with_sends(Some(master), vec![]),
        &[id],
    );
    let directory = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media_map(&[(id, 2, &source)]),
        64,
        directory.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "Set project cycle",
                vec![Command::SetLoopRegion(SetLoopRegion {
                    enabled: true,
                    start_sample: 20,
                    end_sample: 60,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(64),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    assert_eq!(
        service.project().loop_region(),
        float_core::LoopRegion::new(true, 20, 60).unwrap()
    );

    let (output, service) = render(service, 40, 1, 50);
    assert_eq!(output.len(), 50 * 2);
    let ramp = (SAMPLE_RATE / 1_000 * 15) as f32;
    // Derive the interleaved reference from timeline position, not rendered output.
    let expected_waveform: Vec<f32> = (0..50)
        .flat_map(|frame| {
            let (position, gain) = if frame < 20 {
                (40 + frame, (20 - frame) as f32 / ramp)
            } else {
                let offset = frame - 20;
                (
                    20 + offset,
                    (offset as f32 / ramp).min((40 - offset) as f32 / ramp),
                )
            };
            let left = position as f32;
            let right = -left - 3.0;
            [left * gain * 1.0, right * gain * 1.0]
        })
        .collect();
    assert_eq!(output.len(), expected_waveform.len());
    for (actual, expected) in output.iter().zip(&expected_waveform) {
        assert!((actual - expected).abs() < 1e-5);
    }
    for frame in 0..50 {
        let (sample, gain) = if frame < 20 {
            ((40 + frame) as f32, (20 - frame) as f32 / ramp)
        } else {
            let offset = frame - 20;
            (
                (20 + offset) as f32,
                (offset as f32 / ramp).min((40 - offset) as f32 / ramp),
            )
        };
        let expected = sample * gain;
        let expected_right = (-sample - 3.0) * gain;
        assert_eq!(
            output[frame * 2].to_bits(),
            expected.to_bits(),
            "left frame {frame}"
        );
        assert_eq!(
            output[frame * 2 + 1].to_bits(),
            expected_right.to_bits(),
            "right frame {frame}"
        );
    }
    assert_eq!(service.transport().position(), 50);
    service.shutdown().unwrap();
}

#[test]
fn music_static_two_audio_tracks_sum_across_cycle() {
    let id = media_id(998);
    let source: Vec<f32> = (0..100)
        .flat_map(|i| [i as f32, -(i as f32) - 3.0])
        .collect();
    let master = track_id(3);
    let project = build_project_with_mixer(
        vec![
            audio_track(
                2,
                vec![audio_clip(1, id, 0, 0, 100)],
                TrackMixState::default(),
            ),
            audio_track(
                4,
                vec![audio_clip(5, id, 0, 0, 100)],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::with_sends(Some(master), vec![]),
        &[id],
    );
    let directory = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media_map(&[(id, 2, &source)]),
        64,
        directory.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "Set project cycle",
                vec![Command::SetLoopRegion(SetLoopRegion {
                    enabled: true,
                    start_sample: 20,
                    end_sample: 60,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(64),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    let (output, service) = render(service, 40, 1, 50);
    assert_eq!(output.len(), 50 * 2);
    let ramp = (SAMPLE_RATE / 1_000 * 15) as f32;
    // Derive the interleaved reference from timeline position, not rendered output.
    let expected_waveform: Vec<f32> = (0..50)
        .flat_map(|frame| {
            let (position, gain) = if frame < 20 {
                (40 + frame, (20 - frame) as f32 / ramp)
            } else {
                let offset = frame - 20;
                (
                    20 + offset,
                    (offset as f32 / ramp).min((40 - offset) as f32 / ramp),
                )
            };
            let left = position as f32;
            let right = -left - 3.0;
            [left * gain * 2.0, right * gain * 2.0]
        })
        .collect();
    assert_eq!(output.len(), expected_waveform.len());
    for (actual, expected) in output.iter().zip(&expected_waveform) {
        assert!((actual - expected).abs() < 1e-5);
    }
    for frame in 0..50 {
        let (sample, gain) = if frame < 20 {
            ((40 + frame) as f32, (20 - frame) as f32 / ramp)
        } else {
            let offset = frame - 20;
            (
                (20 + offset) as f32,
                (offset as f32 / ramp).min((40 - offset) as f32 / ramp),
            )
        };
        let expected = sample * gain * 2.0;
        let expected_right = (-sample - 3.0) * gain * 2.0;
        assert!(
            (output[frame * 2] - expected).abs() < 1e-5,
            "left frame {frame}"
        );
        assert!(
            (output[frame * 2 + 1] - expected_right).abs() < 1e-5,
            "right frame {frame}"
        );
    }
    assert_eq!(service.transport().position(), 50);
    service.shutdown().unwrap();
}

#[test]
fn music_cycle_admits_own_pan_and_looped_clips() {
    for shape in ["looped clip", "pan automation"] {
        let id = media_id(997);
        let source = [0.25_f32; 100];
        let master = track_id(3);
        let mut clip = audio_clip(1, id, 0, 0, 100);
        if shape == "looped clip" {
            let ClipContent::Audio(audio) = &mut clip.content else {
                unreachable!()
            };
            audio.looped = true;
        }
        let lanes = if shape == "pan automation" {
            vec![float_core::AutomationLane::new(
                float_core::AutomationLaneId::from_uuid(Uuid::from_u128(10)),
                float_core::AutomationTarget::TrackPan { track: track_id(2) },
                float_core::AutomationTimebase::AbsoluteSample,
            )]
        } else {
            vec![]
        };
        let mut tracks = vec![Track::from_parts(
            track_id(2),
            TrackKind::Audio,
            "Audio",
            vec![clip],
            vec![],
            lanes,
            TrackMixState::default(),
        )];
        tracks.push(Track::new(master, TrackKind::Master, "Master"));
        let project =
            build_project_with_mixer(tracks, MixerState::with_sends(Some(master), vec![]), &[id]);
        let directory = tempfile::tempdir().unwrap();
        let mut service = EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media_map(&[(id, 1, &source)]),
            64,
            directory.path(),
            vec![],
        )
        .unwrap();
        service.transport().seek(17);
        let before = service.snapshot();
        let position = service.transport().position();
        let result = service.apply_batch(
            Batch::new(
                "Set project cycle",
                vec![Command::SetLoopRegion(SetLoopRegion {
                    enabled: true,
                    start_sample: 20,
                    end_sample: 60,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(64),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        );
        // 0.2.0: looped Audio clips are a pure function of the mapped source
        // sample, so Music admits them in a cycle exactly like Legacy. PCM
        // parity lives in tests/music_legacy_compat_020.rs.
        result.unwrap_or_else(|error| panic!("{shape}: Music must admit the cycle: {error:?}"));
        assert!(service.snapshot().revision() > before.revision(), "{shape}");
        assert!(service.project().loop_region().enabled(), "{shape}");
        assert_eq!(service.transport().position(), position, "{shape}");
        service.shutdown().unwrap();
    }
}

#[test]
fn loop_wrap_and_note_chase_are_allocation_free() {
    let track = midi_synth_track(
        64_100,
        vec![midi_clip_with_events(
            64_101,
            0,
            1_920_000,
            vec![midi_note(0, 1_920_000, 60, 100)],
            vec![
                MidiEvent {
                    channel: 0,
                    at: BeatTick::ZERO,
                    kind: MidiEventKind::PitchBend { value: 10_000 },
                },
                MidiEvent {
                    channel: 0,
                    at: BeatTick::ZERO,
                    kind: MidiEventKind::ControlChange {
                        controller: 1,
                        value: 64,
                    },
                },
            ],
        )],
        TrackMixState::default(),
    );
    let base = build_project(vec![track], &[]);
    let project = Project::with_project_state(
        base.meta().clone(),
        base.tracks().to_vec(),
        base.mixer().clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        float_core::LoopRegion::new(true, 12_000, 24_000).unwrap(),
    )
    .unwrap();
    let mut service = build_service(project, HashMap::new());
    let transport = service.transport();
    transport.seek(23_900);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 512];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(transport.position(), 12_156);
    assert!(output.iter().any(|sample| *sample != 0.0));
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn loop_wrap_chases_held_note_and_repeats_note_off() {
    let mut synth = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(64_111)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".to_owned(),
        },
        "synth-slot",
        0,
    );
    synth.set_param("release_ms".to_owned(), 1.0);
    let track = Track::from_parts(
        track_id(64_110),
        TrackKind::Midi,
        "Loop chase",
        vec![midi_clip(
            64_111,
            0,
            1_920_000,
            vec![midi_note(0, 720_000, 60, 127)],
        )],
        vec![synth],
        Vec::new(),
        TrackMixState::default(),
    );
    let base = build_project(vec![track], &[]);
    let project = Project::with_project_state(
        base.meta().clone(),
        base.tracks().to_vec(),
        base.mixer().clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        float_core::LoopRegion::new(true, 12_000, 24_000).unwrap(),
    )
    .unwrap();
    let service = build_service(project, HashMap::new());
    let (output, service) = render(service, 17_000, 19, 1_024);
    let energy = |from: usize, to: usize| {
        output[from * 2..to * 2]
            .iter()
            .map(|sample| sample.abs())
            .sum::<f32>()
    };
    assert_eq!(energy(5_500, 6_500), 0.0, "release must finish before wrap");
    assert!(
        energy(7_800, 8_800) > 0.0,
        "held note must be chased at loop start"
    );
    assert_eq!(
        energy(17_500, 18_500),
        0.0,
        "the repeated note-off must release the chased voice"
    );
    service.shutdown().unwrap();
}

fn expressive_synth_track(id: u128, events: Vec<MidiEvent>) -> Track {
    let mut synth = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(id + 1)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".to_owned(),
        },
        "expressive-synth",
        0,
    );
    synth.set_param("waveform".to_owned(), 0.0);
    synth.set_param("attack_ms".to_owned(), 0.1);
    synth.set_param("filter_cutoff_hz".to_owned(), 4_000.0);
    synth.set_param("filter_env_amount".to_owned(), 0.0);
    Track::from_parts(
        track_id(id),
        TrackKind::Midi,
        "Expressive MIDI",
        vec![midi_clip_with_events(
            id + 2,
            0,
            3_840_000,
            vec![midi_note(0, 3_840_000, 69, 127)],
            events,
        )],
        vec![synth],
        Vec::new(),
        TrackMixState::default(),
    )
}

fn render_graph_range(graph: &float_engine::CompiledGraph, start: u64, frames: usize) -> Vec<f32> {
    let mut output = vec![0.0_f32; frames * 2];
    let mut rendered = 0_usize;
    while rendered < frames {
        let chunk = (frames - rendered).min(4_096);
        graph.render_offline_block(
            start + rendered as u64,
            &mut output[rendered * 2..(rendered + chunk) * 2],
        );
        rendered += chunk;
    }
    output
}

fn positive_crossing_frequency(samples: &[f32], skip_frames: usize) -> f64 {
    let frames = samples.len() / 2;
    let mut previous = samples[skip_frames.saturating_sub(1) * 2];
    let crossings = (skip_frames..frames)
        .filter(|&frame| {
            let current = samples[frame * 2];
            let crossed = previous <= 0.0 && current > 0.0;
            previous = current;
            crossed
        })
        .count();
    crossings as f64 * f64::from(SAMPLE_RATE) / (frames - skip_frames) as f64
}

#[test]
fn midi_clip_pitch_bend_changes_builtin_synth_rendered_pitch() {
    let center = GraphCompiler::new()
        .compile(
            &build_project(vec![expressive_synth_track(68_100, Vec::new())], &[]),
            &HashMap::new(),
            1,
        )
        .unwrap();
    let bent = GraphCompiler::new()
        .compile(
            &build_project(
                vec![expressive_synth_track(
                    68_200,
                    vec![MidiEvent {
                        channel: 0,
                        at: BeatTick::ZERO,
                        kind: MidiEventKind::PitchBend { value: 16_383 },
                    }],
                )],
                &[],
            ),
            &HashMap::new(),
            2,
        )
        .unwrap();
    let center_audio = render_graph_range(&center, 0, 48_000);
    let bent_audio = render_graph_range(&bent, 0, 48_000);
    let center_hz = positive_crossing_frequency(&center_audio, 4_800);
    let bent_hz = positive_crossing_frequency(&bent_audio, 4_800);
    assert!((center_hz - 440.0).abs() < 1.0, "center={center_hz}");
    assert!((bent_hz - 493.88).abs() < 1.0, "bent={bent_hz}");
}

#[test]
fn controller_chase_restores_pitch_bend_on_seek_and_loop_wrap() {
    let graph = GraphCompiler::new()
        .compile(
            &build_project(
                vec![expressive_synth_track(
                    68_300,
                    vec![
                        MidiEvent {
                            channel: 0,
                            at: BeatTick::ZERO,
                            kind: MidiEventKind::PitchBend { value: 8_192 },
                        },
                        MidiEvent {
                            channel: 0,
                            at: BeatTick::new(960_000).unwrap(),
                            kind: MidiEventKind::PitchBend { value: 16_383 },
                        },
                    ],
                )],
                &[],
            ),
            &HashMap::new(),
            3,
        )
        .unwrap();

    let seek_audio = render_graph_range(&graph, 36_000, 16_000);
    let seek_hz = positive_crossing_frequency(&seek_audio, 2_000);
    assert!((seek_hz - 493.88).abs() < 1.5, "seek={seek_hz}");

    let wrapped_audio = render_graph_range(&graph, 0, 16_000);
    let wrapped_hz = positive_crossing_frequency(&wrapped_audio, 2_000);
    assert!((wrapped_hz - 440.0).abs() < 1.5, "wrap={wrapped_hz}");
}

#[test]
fn test_reorder_track_rendering_invariance() {
    let id_a = media_id(1001);
    let id_b = media_id(1002);
    let source_a: Vec<f32> = vec![0.5; 100];
    let source_b: Vec<f32> = vec![0.2; 100];

    let clip_a = audio_clip(1, id_a, 0, 0, 100);
    let clip_b = audio_clip(2, id_b, 0, 0, 100);

    // プロジェクト1: [Track A, Track B]
    let track_a1 = audio_track(10, vec![clip_a.clone()], TrackMixState::default());
    let track_b1 = audio_track(20, vec![clip_b.clone()], TrackMixState::default());
    let project1 = build_project(vec![track_a1, track_b1], &[id_a, id_b]);
    let service1 = build_service(
        project1,
        media_map(&[(id_a, 1, &source_a), (id_b, 1, &source_b)]),
    );
    let (output1, service1) = render(service1, 0, 1, 100);
    service1.shutdown().unwrap();

    // プロジェクト2: [Track B, Track A]
    let track_a2 = audio_track(10, vec![clip_a], TrackMixState::default());
    let track_b2 = audio_track(20, vec![clip_b], TrackMixState::default());
    let project2 = build_project(vec![track_b2, track_a2], &[id_a, id_b]);
    let service2 = build_service(
        project2,
        media_map(&[(id_a, 1, &source_a), (id_b, 1, &source_b)]),
    );
    let (output2, service2) = render(service2, 0, 1, 100);
    service2.shutdown().unwrap();

    // 音声出力が完全に一致することを確認
    assert_eq!(output1, output2);
}

#[test]
fn output_tap_capture_is_bit_exact_and_rt_callback_does_not_allocate() {
    let media = media_id(58_000);
    let source: Vec<f32> = (0..2_048).map(|i| ((i % 64) as f32 / 64.0) - 0.5).collect();
    let track = Track::from_parts(
        track_id(58_000),
        TrackKind::Audio,
        "tap source",
        vec![audio_clip(58_000, media, 0, 0, source.len() as i64)],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let playback = media_map(&[(media, 1, &source)]);
    let mut service = build_service(project, playback);
    let tap = service.output_tap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let wav_path = dir.path().join("tap.wav");
    let session = tap.start_capture(&wav_path, SAMPLE_RATE).unwrap();
    assert!(tap.is_enabled());

    let mut expected = Vec::new();
    let mut output = [0.0_f32; 256];
    assert_no_alloc::reset_violation_count();
    for _ in 0..8 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        expected.extend_from_slice(&output);
        thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(assert_no_alloc::violation_count(), 0);
    let report = session.stop().unwrap();
    assert!(!tap.is_enabled());
    assert_eq!(report.dropped_samples, 0);
    assert_eq!(report.frames, expected.len() as u64 / 2);
    assert_eq!(report.non_finite, 0);
    assert!(report.peak > 0.0);

    let mut reader = hound::WavReader::open(&wav_path).unwrap();
    assert_eq!(reader.spec().channels, 2);
    assert_eq!(reader.spec().sample_rate, SAMPLE_RATE);
    let captured: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(
        captured, expected,
        "capture must be a bit-exact copy of the RT output"
    );

    // Disabled again: further callbacks must not touch the ring.
    let captured_before = tap.captured_samples();
    rt.process(&mut output);
    assert_eq!(tap.captured_samples(), captured_before);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn midi_note_rendering_is_bit_exact_with_legacy_formula_across_all_keys_and_sample_rates() {
    // Exact legacy formula used prior to optimization
    const MIDI_SYNTH_GAIN: f32 = 0.12;
    fn legacy_render_midi_sample(
        key: u8,
        velocity: u8,
        start_sample: i64,
        end_sample: i64,
        timeline_sample: i64,
        sample_rate: u32,
    ) -> (f32, f32) {
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        if timeline_sample < start_sample || timeline_sample >= end_sample {
            return (left, right);
        }
        let relative = timeline_sample.saturating_sub(start_sample);
        let duration = end_sample.saturating_sub(start_sample).max(1);
        let frequency = 440.0_f64 * 2.0_f64.powf((f64::from(key) - 69.0) / 12.0);
        let phase = std::f64::consts::TAU * frequency * (relative as f64 / f64::from(sample_rate));
        let attack = (relative as f32 / 64.0).clamp(0.0, 1.0);
        let release = ((duration - relative) as f32 / 64.0).clamp(0.0, 1.0);
        let envelope = attack.min(release);
        let amplitude = (f32::from(velocity) / 127.0) * MIDI_SYNTH_GAIN * envelope;
        let sample = (phase.sin() as f32) * amplitude;
        left += sample;
        right += sample;
        (left, right)
    }

    let sample_rates = [44_100, 48_000, 96_000];
    for &sr in &sample_rates {
        let tempo_map = float_core::TempoMap::constant(sr, 120.0).unwrap();
        // 480_000 ticks @ 120BPM = 0.25s = sr / 4 samples
        let start_tick = BeatTick::new(480_000).unwrap();
        // 960_000 ticks @ 120BPM = 0.5s = sr / 2 samples
        let len_tick = BeatTick::new(960_000).unwrap();

        let start_sample = tempo_map.beat_to_sample(start_tick).get();
        let end_sample = tempo_map
            .beat_to_sample(start_tick.checked_add(len_tick.get()).unwrap())
            .get();

        for key in 0..=127 {
            let clip = Clip::new(
                clip_id(1),
                ClipPlacement::Musical { start: start_tick },
                ClipExtent::Musical { len: len_tick },
                ClipContent::Midi(MidiClipContent {
                    notes: vec![Note {
                        channel: 0,
                        start: BeatTick::ZERO,
                        len: len_tick,
                        key,
                        velocity: 100,
                    }],
                    events: Vec::new(),
                    local_start: BeatTick::ZERO,
                    local_len: len_tick,
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap();

            let track = Track::from_parts(
                track_id(1),
                TrackKind::Midi,
                "Test Note Track".to_owned(),
                vec![clip],
                Vec::new(),
                Vec::new(),
                TrackMixState::default(),
            );

            let meta = ProjectMeta::new(
                1,
                project_id(1),
                sr,
                tempo_map.clone(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap();

            let project =
                Project::new(meta, vec![track], MixerState::default(), Vec::new()).unwrap();
            let graph = GraphCompiler::new()
                .compile(&project, &HashMap::new(), 0)
                .unwrap();

            // Test boundaries, attack, sustain, release, and seek points
            let test_samples = [
                0,
                start_sample.saturating_sub(10),
                start_sample.saturating_sub(1),
                start_sample,
                start_sample + 1,
                start_sample + 16,
                start_sample + 32,
                start_sample + 63,
                start_sample + 64,
                start_sample + 100,
                start_sample + 500,
                (start_sample + end_sample) / 2,
                end_sample - 64,
                end_sample - 63,
                end_sample - 32,
                end_sample - 1,
                end_sample,
                end_sample + 1,
                end_sample + 100,
            ];

            for &t_sample in &test_samples {
                let mut block = [0.0_f32; 2];
                graph.render_offline_block(t_sample as u64, &mut block);

                let (exp_l, exp_r) =
                    legacy_render_midi_sample(key, 100, start_sample, end_sample, t_sample, sr);

                assert_eq!(
                    block[0].to_bits(),
                    exp_l.to_bits(),
                    "f32 bit mismatch for key={key}, sr={sr}, sample={t_sample}: left actual={}, expected={}",
                    block[0],
                    exp_l
                );
                assert_eq!(
                    block[1].to_bits(),
                    exp_r.to_bits(),
                    "f32 bit mismatch for key={key}, sr={sr}, sample={t_sample}: right actual={}, expected={}",
                    block[1],
                    exp_r
                );
            }
        }
    }
}

#[test]
fn app_disabled_plugin_is_bypassed_before_instantiation_without_changing_project_state() {
    let media = media_id(71_001);
    let instance = InstanceId::from_uuid(Uuid::from_u128(71_002));
    let track = Track::from_parts(
        track_id(71_001),
        TrackKind::Audio,
        "Excluded plugin",
        vec![audio_clip(71_001, media, 0, 0, 16)],
        vec![EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "this-plugin-must-never-load".into(),
            },
            "excluded",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(vec![track], &[media]);
    let original = project.clone();
    let source = [0.25_f32; 16];
    let directory = tempfile::tempdir().unwrap();
    let service = EngineService::new_with_plugin_exclusions(
        CommandBus::new(project),
        media_map(&[(media, 1, &source)]),
        256,
        directory.path(),
        vec!["vst3:this-plugin-must-never-load".into()],
    )
    .unwrap();
    let offline = service.render_current(0, 16).unwrap();
    assert_samples_bit_exact(&offline.samples, &stereo(&source));
    assert_eq!(offline.warnings.len(), 1);
    assert_eq!(offline.warnings[0].code, "plugin_unavailable");
    assert_eq!(service.snapshot().project(), &original);
    service.shutdown().unwrap();
}

/// Run with real SDK bundles and FLOAT_PLUGIN_HOST; no missing-fixture skip.
#[test]
#[ignore = "requires FLOAT_PLUGIN_HOST, FLOAT_VST3_SYNTH_BUNDLE and FLOAT_VST3_AGAIN_BUNDLE"]
fn music_profile_vst3_instrument_and_effect_render() {
    let _guard = sandbox_child_test_guard();
    let synth = std::env::var("FLOAT_VST3_SYNTH_BUNDLE").expect("synth bundle required");
    let effect = std::env::var("FLOAT_VST3_AGAIN_BUNDLE").expect("effect bundle required");
    assert!(std::path::Path::new(&synth).exists());
    assert!(std::path::Path::new(&effect).exists());
    assert!(std::path::Path::new(&std::env::var("FLOAT_PLUGIN_HOST").unwrap()).is_file());
    let cache = tempfile::tempdir().unwrap();
    // Run this ignored test in isolation: the cache directory is process-wide.
    assert!(float_plugin::use_vst3_cache_dir(cache.path().to_path_buf()));
    let descriptors =
        float_plugin::Vst3Backend.scan_in(&[synth.into(), effect.into()], cache.path());
    let synth = descriptors
        .iter()
        .find(|d| d.capability == float_plugin::PluginCapability::Instrument)
        .expect("scanner must find the instrument class")
        .plugin_id
        .id
        .clone();
    let effect = descriptors
        .iter()
        .find(|d| {
            d.capability == float_plugin::PluginCapability::Effect
                && d.bundle_path.as_deref().is_some_and(|p| {
                    p == std::path::Path::new(&std::env::var("FLOAT_VST3_AGAIN_BUNDLE").unwrap())
                })
        })
        .expect("scanner must find the AGain effect class")
        .plugin_id
        .id
        .clone();
    assert!(
        float_plugin::resolve_vst3_target(&synth)
            .unwrap()
            .class_id
            .is_some()
    );
    assert!(
        float_plugin::resolve_vst3_target(&effect)
            .unwrap()
            .class_id
            .is_some()
    );
    let plugin = |id, path: String, slot| {
        EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(id)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: path,
            },
            slot,
            0,
        )
    };
    let mut again = plugin(81_003, effect, "effect");
    again.set_param("gain".to_owned(), 0.25);
    let make_midi = |chain| {
        Track::from_parts(
            track_id(81_001),
            TrackKind::Midi,
            "VST3 MIDI",
            vec![midi_clip(
                81_001,
                0,
                1_920,
                vec![midi_note(0, 1_920, 69, 100)],
            )],
            chain,
            Vec::new(),
            TrackMixState::default(),
        )
    };
    let master = track_id(81_004);
    let make_project = |chain| {
        build_project_with_mixer(
            vec![
                make_midi(chain),
                Track::new(master, TrackKind::Master, "Master"),
            ],
            MixerState::with_sends(Some(master), vec![]),
            &[],
        )
    };
    let control_project = make_project(vec![plugin(81_002, synth.clone(), "instrument")]);
    let project = make_project(vec![plugin(81_002, synth, "instrument"), again]);
    let directory = tempfile::tempdir().unwrap();
    let mut control = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(control_project),
        PlaybackMedia::new(),
        64,
        directory.path(),
        vec![],
    )
    .unwrap();
    control
        .apply_batch(
            Batch::new(
                "volume",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: track_id(81_001),
                    value: TrackParam::Volume(Db::new(-1.0).unwrap()),
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    let control_audio = control.render_current(0, 4096).unwrap();
    control.shutdown().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        directory.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "volume",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: track_id(81_001),
                    value: TrackParam::Volume(Db::new(-1.0).unwrap()),
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    let snapshot = service.snapshot();
    assert_eq!(snapshot.plugin_health().len(), 2);
    assert!(
        snapshot
            .plugin_health()
            .iter()
            .all(|p| p.health == float_plugin_sandbox::PluginHealth::Available)
    );
    let rendered = service.render_current(0, 4096).unwrap();
    assert!(rendered.samples.iter().any(|x| x.abs() > 1e-6));
    assert!(rendered.samples.iter().all(|x| x.is_finite()));
    assert!(
        rendered
            .samples
            .iter()
            .zip(&control_audio.samples)
            .any(|(effect, control)| (effect - control).abs() > 1e-5),
        "AGain must change the instrument output"
    );
    // An instrument bypass is unsupported in Music; the batch must stay atomic.
    let bypass_command = |instance, enabled| {
        Command::SetEffectEnabled(float_core::SetEffectEnabled {
            instance: InstanceId::from_uuid(Uuid::from_u128(instance)),
            enabled,
        })
    };
    let before_rejected = service.project().clone();
    let rejected_revision = service.snapshot().revision();
    assert!(
        service
            .apply_batch(
                Batch::new(
                    "instrument bypass must remain atomic",
                    vec![bypass_command(81_003, false), bypass_command(81_002, false)],
                ),
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(2),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
                ),
            )
            .is_err()
    );
    assert_eq!(service.project(), &before_rejected);
    assert_eq!(service.snapshot().revision(), rejected_revision);
    // Held-note/note-off continuity across a live post-instrument bypass is
    // judged in music_vst3_sdk_bypass.rs against a deterministic pre-FX oracle.
    let (rt_audio, mut service) = render_sandbox(service, 0, 64, 64);
    assert!(
        rt_audio.iter().any(|x| x.abs() > 1e-6),
        "RT output is silent"
    );
    assert!(rt_audio.iter().all(|x| x.is_finite()));
    service.transport().stop();
    let save_as = tempfile::tempdir().unwrap();
    let saved = service
        .save_project(save_as.path(), "vst3-music-test")
        .unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(
        !saved.plugin_state_capture_incomplete,
        "{:?}",
        saved.plugin_state_capture_failed_instances
    );
    assert_eq!(saved.saved_plugin_states().len(), 2);
    // Recompile after Save As while the compiler was created for the original directory.
    service
        .apply_batch(
            Batch::new(
                "recompile after save as",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: track_id(81_001),
                    value: TrackParam::Volume(Db::new(-2.0).unwrap()),
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    assert!(
        service
            .render_current(0, 4096)
            .unwrap()
            .samples
            .iter()
            .any(|x| x.abs() > 1e-6)
    );
    let loaded = float_persist::load_project(save_as.path())
        .into_loaded()
        .unwrap();
    let reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        PlaybackMedia::new(),
        64,
        save_as.path(),
        vec![],
    )
    .unwrap();
    let restored = reopened.render_current(0, 4096).unwrap();
    assert!(restored.samples.iter().any(|x| x.abs() > 1e-6));
    assert!(restored.samples.iter().all(|x| x.is_finite()));
    assert_eq!(restored.samples.len(), rendered.samples.len());
    assert!(
        restored
            .samples
            .iter()
            .zip(&rendered.samples)
            .all(|(a, b)| (a - b).abs() < 1e-4),
        "reopened output differs from saved state"
    );
    reopened.shutdown().unwrap();
    service.shutdown().unwrap();
}

#[test]
fn physical_registry_renders_midi_after_project_roundtrip_without_rt_allocations() {
    for registration in float_dsp::physical::REGISTRY {
        let parameter = registration
            .parameters
            .iter()
            .find(|p| p.id == "model")
            .unwrap();
        let nondefault = if parameter.max != parameter.default {
            parameter.max
        } else {
            parameter.min
        };
        assert_ne!(nondefault, parameter.default);
        let make_project = |value, with_note| {
            let notes = if with_note {
                vec![midi_note(0, 480_000, 60, 120)]
            } else {
                Vec::new()
            };
            let track = Track::from_parts(
                track_id(98_000),
                TrackKind::Midi,
                registration.name,
                vec![midi_clip(98_001, 0, 1_920_000, notes)],
                vec![builtin_effect(
                    98_002,
                    registration.id,
                    &[(parameter.id, value)],
                )],
                Vec::new(),
                TrackMixState::default(),
            );
            build_project(vec![track], &[])
        };
        let project = make_project(nondefault, true);
        let directory = tempfile::tempdir().unwrap();
        float_persist::save_project(
            directory.path(),
            &project,
            float_core::ProjectRevision::new(1),
            "test",
        )
        .unwrap();
        let loaded = float_persist::load_project(directory.path());
        let restored = loaded.loaded().unwrap().project();
        assert_eq!(restored.tracks(), project.tracks());
        let graph = GraphCompiler::new()
            .compile(restored, &HashMap::new(), 256)
            .unwrap();
        let mut output = vec![0.0_f32; 8192];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| graph.render_offline_block(0, &mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(peak_of(&output) > 1.0e-6, "{} is silent", registration.id);
        let meters = graph
            .instance_meters(InstanceId::from_uuid(Uuid::from_u128(98_002)))
            .expect("physical instrument has an instance meter");
        assert!(meters.input_spectrum.is_none());
        let spectrum = meters
            .output_spectrum
            .expect("physical instrument has an output FFT");
        assert!(spectrum.magnitudes_db.iter().any(|db| *db > -100.0));
        let render_control = |project: &Project| {
            let graph = GraphCompiler::new()
                .compile(project, &HashMap::new(), 256)
                .unwrap();
            let mut samples = vec![0.0_f32; 8192];
            graph.render_offline_block(0, &mut samples);
            samples
        };
        let original = render_control(&project);
        assert_eq!(output.len(), original.len());
        assert_eq!(output, original, "saved parameters changed rendered audio");
        let default = render_control(&make_project(parameter.default, true));
        assert_eq!(default.len(), output.len());
        assert!(
            output
                .iter()
                .zip(&default)
                .any(|(a, b)| (a - b).abs() > 1.0e-5),
            "model parameter did not change audio for {}",
            registration.id
        );
        let no_note = render_control(&make_project(nondefault, false));
        assert_eq!(no_note.len(), output.len());
        assert!(
            no_note.iter().all(|sample| *sample == 0.0),
            "instrument sounded without MIDI"
        );

        let processor = float_plugin::RtPluginProcessor::builtin(
            registration.id,
            SAMPLE_RATE,
            &Default::default(),
            0,
        )
        .unwrap();
        let mut left = 0.0;
        let mut right = 0.0;
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            assert!(processor.set_parameter_rt(parameter.id, parameter.min));
            processor.note_on_scoped(60, 100, 0, true);
            processor.process_frame(&mut left, &mut right);
            processor.control_change_scoped(64, 127, 0, true);
            processor.note_off_scoped(60, 0, true);
            processor.pitch_bend(8192);
            processor.set_pitch_bend_range(2);
            processor.channel_pressure(64);
            processor.reset_instrument();
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
    }
}

#[test]
fn physical_registry_engine_demo_wav() {
    let Ok(directory) = std::env::var("FLOAT_PHYSICAL_ENGINE_DEMO_OUT") else {
        return;
    };
    std::fs::create_dir_all(&directory).unwrap();
    for registration in float_dsp::physical::REGISTRY {
        let models = registration.parameters.iter().find(|p| p.id == "model");
        let count = models.map_or(1, |p| p.max as usize + 1);
        for model in 0..count {
            let parameters = models.map_or_else(Vec::new, |p| vec![(p.id, model as f64)]);
            let track = Track::from_parts(
                track_id(98_100),
                TrackKind::Midi,
                registration.name,
                vec![midi_clip(
                    98_101,
                    0,
                    1_920_000,
                    vec![
                        midi_note(0, 240_000, 60, 100),
                        midi_note(300_000, 240_000, 64, 100),
                        midi_note(600_000, 480_000, 67, 110),
                    ],
                )],
                vec![builtin_effect(98_102, registration.id, &parameters)],
                Vec::new(),
                TrackMixState::default(),
            );
            let project = build_project(vec![track], &[]);
            let graph = GraphCompiler::new()
                .compile(&project, &HashMap::new(), 256)
                .unwrap();
            let mut samples = vec![0.0_f32; SAMPLE_RATE as usize * 4];
            graph.render_offline_block(0, &mut samples);
            let path =
                std::path::Path::new(&directory).join(format!("{}-{model}.wav", registration.id));
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut writer = hound::WavWriter::create(path, spec).unwrap();
            for sample in samples {
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
        }
    }
}
