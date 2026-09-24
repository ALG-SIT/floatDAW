//! Regression tests for float-engine defects found in the repo-wide issue sweep.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, EffectInstance, InstanceId, MediaAsset,
    MediaId, MediaStorageMode, MixerState, PermissionLevel, PluginBackendKind, PluginId, Project,
    ProjectId, ProjectMeta, SampleTime, SetEffectEnabled, StretchMode, TimeSignature, Timestamp,
    Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    BlockEvent, EngineService, GraphCompiler, PlaybackMedia, RtEvent, RtTrackParameter,
};
use float_media::MediaBuffer;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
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

fn audio_clip(id: u128, media: MediaId, len: i64) -> Clip {
    Clip::new(
        ClipId::from_uuid(Uuid::from_u128(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, len, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn audio_track(id: u128, clips: Vec<Clip>, chain: Vec<EffectInstance>) -> Track {
    Track::from_parts(
        track_id(id),
        TrackKind::Audio,
        format!("Track {id}"),
        clips,
        chain,
        Vec::new(),
        TrackMixState::default(),
    )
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

fn build_project(tracks: Vec<Track>, mixer: MixerState, media: &[MediaId]) -> Project {
    let tempo_map = float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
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

fn media_map(entries: &[(MediaId, &[f32])]) -> PlaybackMedia {
    entries
        .iter()
        .map(|(id, samples)| {
            (
                *id,
                MediaBuffer::new(Arc::<[f32]>::from(*samples), 1, SAMPLE_RATE).unwrap(),
            )
        })
        .collect::<HashMap<_, _>>()
}

fn disable_effect(project: Project, instance: u128) -> Project {
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "disable effect",
            vec![Command::SetEffectEnabled(SetEffectEnabled {
                instance: InstanceId::from_uuid(Uuid::from_u128(instance)),
                enabled: false,
            })],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
        ),
    )
    .unwrap();
    bus.project().clone()
}

fn render_metronome(block_frames: usize, total_frames: usize) -> Vec<f32> {
    let project = build_project(Vec::new(), MixerState::default(), &[]);
    let mut service =
        EngineService::new(CommandBus::new(project), PlaybackMedia::default(), 64).unwrap();
    service.transport().set_metronome_enabled(true);
    service.transport().set_metronome_volume(1.0);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut rendered = Vec::with_capacity(total_frames * 2);
    let mut block = vec![0.0_f32; block_frames * 2];
    while rendered.len() < total_frames * 2 {
        rt.process(&mut block);
        rendered.extend_from_slice(&block);
    }
    rendered.truncate(total_frames * 2);
    drop(rt);
    service.shutdown().unwrap();
    rendered
}

/// A click that starts mid-callback must continue from frame zero of the next
/// callback. The trigger frame used to stay armed, so every later callback
/// paused the click until that frame and the click came out chopped.
#[test]
fn metronome_click_is_independent_of_callback_size() {
    // Beat 1 at 120 BPM / 48 kHz is sample 24 000, which is not aligned to 127.
    let total = 30_000;
    let reference = render_metronome(4_000, total);
    let small = render_metronome(127, total);
    let beat_one = 24_000 * 2;
    assert!(
        reference[beat_one..beat_one + 4_800]
            .iter()
            .any(|sample| sample.abs() > 0.1),
        "the reference render must contain the beat-one click"
    );
    for (index, (expected, actual)) in reference.iter().zip(&small).enumerate() {
        assert!(
            (expected - actual).abs() < 1.0e-6,
            "sample {index}: {expected} (4000-frame callbacks) != {actual} (127-frame callbacks)"
        );
    }
}

/// Positions past `i64::MAX` are outside the Core time domain. The metronome used
/// to restart its grid search from beat zero there and spin in the callback.
#[test]
fn metronome_does_not_hang_past_the_core_time_domain() {
    let (done_sender, done_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let project = build_project(Vec::new(), MixerState::default(), &[]);
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::default(), 64).unwrap();
        service.transport().set_metronome_enabled(true);
        service.transport().seek(u64::MAX - 1_000);
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut block = [0.0_f32; 256];
        rt.process(&mut block);
        drop(rt);
        service.shutdown().unwrap();
        let _ = done_sender.send(block.iter().all(|sample| sample.is_finite()));
    });
    let finite = done_receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("the RT callback must return in bounded time");
    assert!(finite);
}

/// Offline renders and callbacks larger than the compiled scratch capacity used
/// to trip an `assert!` inside the render loop instead of being split.
#[test]
fn render_longer_than_scratch_capacity_is_split_instead_of_panicking() {
    let media = media_id(90_001);
    let source = (0..10_000)
        .map(|index| ((index % 97) as f32 / 97.0) - 0.5)
        .collect::<Vec<_>>();
    let project = build_project(
        vec![audio_track(
            90_001,
            vec![audio_clip(90_001, media, source.len() as i64)],
            Vec::new(),
        )],
        MixerState::default(),
        &[media],
    );
    let playback = media_map(&[(media, &source)]);

    let whole = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut large = vec![0.0_f32; 9_000 * 2];
    whole.render_offline_block(0, &mut large);

    let split = GraphCompiler::new()
        .compile(&project, &playback, 2)
        .unwrap();
    let mut pieces = vec![0.0_f32; 9_000 * 2];
    for (index, chunk) in pieces.chunks_mut(3_000 * 2).enumerate() {
        split.render_offline_block((index * 3_000) as u64, chunk);
    }
    assert_eq!(large, pieces);
    assert!((large[2 * 8_999] - source[8_999]).abs() < 1.0e-6);
}

/// A disabled effect on the master track is compiled as a bypassed processor.
/// The master and bus chains used to run every processor regardless.
#[test]
fn disabled_master_effect_is_bypassed() {
    let media = media_id(90_010);
    let master_id = track_id(90_011);
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "master",
        Vec::new(),
        vec![builtin_effect(
            90_012,
            "float.comp",
            &[("ratio", 1.0), ("makeup_gain_db", 6.020_599_913_279_624)],
        )],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = build_project(
        vec![
            audio_track(90_010, vec![audio_clip(90_010, media, 4)], Vec::new()),
            master,
        ],
        MixerState::new(Some(master_id)),
        &[media],
    );
    let project = disable_effect(project, 90_012);
    let playback = media_map(&[(media, &[0.25; 4])]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut output = [0.0_f32; 8];
    graph.render_offline_block(0, &mut output);
    for sample in output {
        assert!(
            (sample - 0.25).abs() < 1.0e-6,
            "a disabled master effect must pass the signal unchanged, got {sample}"
        );
    }
}

/// A disabled lookahead limiter contributes no latency. The compile-time PDC
/// used to count it anyway, delaying every other track until the first live
/// parameter update re-resolved PDC without it.
#[test]
fn disabled_effect_latency_is_not_compensated_at_compile_time() {
    let media = media_id(90_020);
    let project = build_project(
        vec![
            audio_track(
                90_020,
                Vec::new(),
                vec![builtin_effect(90_021, "float.limiter", &[])],
            ),
            audio_track(90_022, vec![audio_clip(90_022, media, 4)], Vec::new()),
        ],
        MixerState::default(),
        &[media],
    );
    let project = disable_effect(project, 90_021);
    let playback = media_map(&[(media, &[0.5, 0.0, 0.0, 0.0])]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();
    let mut output = [0.0_f32; 2 * 512];
    graph.render_offline_block(0, &mut output);
    assert!(
        (output[0] - 0.5).abs() < 1.0e-6,
        "the impulse must not be delayed by a disabled effect's latency: first sample {}, \
         first non-zero frame {:?}",
        output[0],
        output
            .iter()
            .position(|sample| *sample != 0.0)
            .map(|i| i / 2)
    );
}

/// Block events carry callback-relative offsets. When a loop wrap splits one
/// callback into two render chunks, the second chunk used to restart the offset
/// count at zero, so the event landed late (or in the next callback).
#[test]
fn block_event_offsets_survive_a_loop_wrap_inside_the_callback() {
    let media = media_id(90_030);
    let source = vec![0.25_f32; 10_000];
    let project = build_project(
        vec![audio_track(
            90_030,
            vec![audio_clip(90_030, media, source.len() as i64)],
            Vec::new(),
        )],
        MixerState::default(),
        &[media],
    );
    let mut service =
        EngineService::new(CommandBus::new(project), media_map(&[(media, &source)]), 64).unwrap();
    service.transport().set_loop(true, 0, 1_000);
    service.transport().seek(950);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    service
        .event_sender()
        .send(
            128,
            BlockEvent {
                sample_offset: 100,
                event: RtEvent::SetParam {
                    track: track_id(90_030),
                    parameter: RtTrackParameter::GainDb,
                    value: -120.0,
                    write: None,
                },
            },
        )
        .unwrap();
    let mut output = [0.0_f32; 128 * 2];
    rt.process(&mut output);
    // Frames 50.. are after the wrap; the declick ramp-in keeps them non-zero.
    assert!(
        output[99 * 2].abs() > 1.0e-3,
        "frame 99 precedes the event and must still be audible, got {}",
        output[99 * 2]
    );
    for frame in 100..128 {
        assert!(
            output[frame * 2].abs() < 1.0e-4,
            "frame {frame} follows the -120 dB event and must be silent, got {}",
            output[frame * 2]
        );
    }
    drop(rt);
    service.shutdown().unwrap();
}

/// Changing the project sample rate rescales every timeline position. The
/// transport position was left in old-rate samples, so the playhead jumped.
#[test]
fn sample_rate_change_rescales_the_transport_position() {
    let project = build_project(Vec::new(), MixerState::default(), &[]);
    let mut service =
        EngineService::new(CommandBus::new(project), PlaybackMedia::default(), 64).unwrap();
    service.transport().seek(96_000);
    service.update_sample_rate(44_100).unwrap();
    assert_eq!(service.transport().position(), 88_200);
    service.shutdown().unwrap();
}
