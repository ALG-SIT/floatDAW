//! Phase 0 golden audio, RT event, allocation, and graph-swap acceptance tests.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, MediaAsset, MediaId, MediaStorageMode,
    MixerState, Pan, PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, SetTrackParam,
    StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState, TrackParam,
};
use float_engine::{
    AudioBackendAdapter, BlockEvent, EngineService, NullBackend, PlaybackMedia, RtEvent,
    RtTrackParameter, StreamRequest,
};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;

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
        MixerState::default(),
        media.iter().copied().map(media_asset).collect(),
    )
    .unwrap()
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

    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
    for index in 0..500 {
        let pan = if index % 2 == 0 { -0.25 } else { 0.25 };
        service
            .apply_batch(
                Batch::new(
                    "Swap track pan",
                    vec![Command::SetTrackParam(SetTrackParam {
                        track: track_id(29),
                        value: TrackParam::Pan(Pan::new(pan).unwrap()),
                    })],
                ),
                ApplyContext::execute(Actor::User, Timestamp::new(index), policy.clone()),
            )
            .unwrap();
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
    let project = build_project(
        vec![audio_track(
            30,
            vec![audio_clip(42, id, 0, 0, source.len() as i64)],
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
        "phase0_rt block_frames=128 iterations=10000 median_ns={median} p99_ns={p99} max_ns={max} allocation_violations={}",
        assert_no_alloc::violation_count()
    );
    assert_eq!(assert_no_alloc::violation_count(), 0);
    drop(stream);
    service.shutdown().unwrap();
}
