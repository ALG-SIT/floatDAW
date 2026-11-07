//! Music AU effect bypass through the public EngineService and owned helpers.
use std::sync::Arc;

use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, InsertEffect, InstanceId, MediaAsset,
    MediaId, MediaStorageMode, MixerState, Pan, Project, ProjectId, ProjectMeta, SampleTime,
    SetEffectEnabled, SetEffectParam, StretchMode, TimeSignature, Timestamp, Track, TrackId,
    TrackKind, TrackMixState,
};
use float_engine::{EngineService, PlaybackMedia};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
const BLOCK: u32 = 128;
const MEDIA: u128 = 0x4113_0001;
const DRY: u128 = 0x4113_0002;
const WET: u128 = 0x4113_0003;
const FIXTURE_INSTANCE: u128 = 0x4113_0004;

fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn context(n: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(n),
        CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
    )
}

fn clip(id: u128, len: i64) -> Clip {
    Clip::new(
        ClipId::from_uuid(uid(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                MediaId::from_uuid(uid(MEDIA)),
                SampleTime::ZERO,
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

fn panned_track(id: u128, name: &str, pan: f64, len: i64) -> Track {
    Track::from_parts(
        TrackId::from_uuid(uid(id)),
        TrackKind::Audio,
        name,
        vec![clip(id + 0x100, len)],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            pan: Pan::new(pan).unwrap(),
            ..TrackMixState::default()
        },
    )
}

fn service(source: Vec<f32>) -> EngineService {
    mapped_service(source, |project| project)
}

fn mapped_service(source: Vec<f32>, map: impl FnOnce(Project) -> Project) -> EngineService {
    let len = source.len() as i64;
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uid(0x4113_00ff)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let media_id = MediaId::from_uuid(uid(MEDIA));
    let project = Project::new(
        meta,
        vec![
            Track::new(
                TrackId::from_uuid(uid(0x4113_0005)),
                TrackKind::Master,
                "Master",
            ),
            panned_track(DRY, "dry", -1.0, len),
            panned_track(WET, "wet", 1.0, len),
        ],
        MixerState::new(Some(TrackId::from_uuid(uid(0x4113_0005)))),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/t04.wav",
            "t04-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Arc<[f32]> = Arc::from(source);
    let media =
        PlaybackMedia::from([(media_id, MediaBuffer::new(source, 1, SAMPLE_RATE).unwrap())]);
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(map(project)),
        media,
        16,
        std::env::temp_dir(),
        vec![],
    )
    .unwrap()
}

fn enable(enabled: bool) -> Command {
    Command::SetEffectEnabled(SetEffectEnabled {
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        enabled,
    })
}
fn cutoff(value: f64) -> Command {
    Command::SetEffectParam(SetEffectParam {
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        param_id: "0".into(),
        value,
    })
}
fn insert_lowpass() -> Command {
    Command::InsertEffect(InsertEffect {
        track: TrackId::from_uuid(uid(WET)),
        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
        plugin_id: "au:aufx:lpas:appl".into(),
        at: 0,
    })
}
fn callback(rt: &mut float_engine::RtProcessor, out: &mut [f32]) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(out));
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "callback allocation/free"
    );
    assert!(out.iter().all(|v| v.is_finite()));
    std::thread::sleep(std::time::Duration::from_millis(10));
}

#[test]
#[ignore = "requires owned native Apple AU helper"]
fn music_apple_lowpass_active_bypass_active_history_disk_reopen() {
    let source: Vec<f32> = (0..32768)
        .map(|i| ((i as f32 * 0.7).sin() + (i as f32 * 0.013).sin()) * 0.1)
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let mut service = service(source.clone());
    service
        .apply_batch(
            Batch::new("lowpass", vec![insert_lowpass(), cutoff(500.0)]),
            context(1),
        )
        .unwrap();
    let raw = service.snapshot().plugin_health()[0].raw_latency as usize;
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let mut energy = [0.0f64; 5];
    let mut difference = [0.0f64; 5];
    for step in 0..5 {
        let cursor = service.transport().position();
        match step {
            1 => {
                service
                    .apply_batch(Batch::new("bypass", vec![enable(false)]), context(2))
                    .unwrap();
            }
            2 => {
                service.undo(&policy, false).unwrap();
            }
            3 => {
                service.redo(&policy, false).unwrap();
            }
            4 => {
                service
                    .apply_batch(Batch::new("resume", vec![enable(true)]), context(3))
                    .unwrap();
            }
            _ => {}
        }
        assert_eq!(service.transport().position(), cursor, "edit must not seek");
        assert_eq!(
            service.project().tracks()[2].chain()[0].enabled(),
            step % 2 == 0
        );
        assert_eq!(
            service.project().tracks()[2].chain()[0].params().get("0"),
            Some(&500.0)
        );
        for block in 0..20 {
            let position = service.transport().position() as usize;
            let mut out = [0.0; BLOCK as usize * 2];
            callback(&mut rt, &mut out);
            if block >= 12 {
                let status = service.activation_status();
                assert_eq!(
                    status.callback_active_generation,
                    Some(status.published_generation)
                );
                assert_eq!(
                    service.transport().position(),
                    position as u64 + BLOCK as u64
                );
                for (offset, frame) in out.chunks_exact(2).enumerate() {
                    let dry = source[position + offset - raw - BLOCK as usize];
                    assert!((frame[0] - dry).abs() < 1e-6, "reference PDC");
                    if step % 2 == 1 {
                        assert!((frame[1] - dry).abs() < 1e-6, "bypass aligned dry");
                    }
                    energy[step] += (frame[1] as f64).powi(2);
                    difference[step] += ((frame[1] - dry) as f64).powi(2);
                }
            }
        }
    }
    for step in [0, 2, 4] {
        assert!(energy[step] > 0.01, "actual wet nonzero {energy:?}");
        assert!(
            difference[step] > 1.0,
            "actual lowpass must differ from dry {difference:?}"
        );
    }
    eprintln!("native Apple lowpass raw={raw} energy={energy:?} dry_difference={difference:?}");
    // Mixed rejection cannot change history, DSP, generation or cursor.
    let before = service.project().clone();
    let revision = service.snapshot().revision();
    let status = service.activation_status();
    let cursor = service.transport().position();
    let rejected = service.apply_batch(
        Batch::new(
            "reject mixed",
            vec![
                enable(false),
                Command::InsertEffect(InsertEffect {
                    track: TrackId::from_uuid(uid(WET)),
                    instance: InstanceId::from_uuid(uid(0xdead)),
                    plugin_id: "au:unsupported-fixture".into(),
                    at: 1,
                }),
            ],
        ),
        context(4),
    );
    assert!(rejected.is_err());
    assert_eq!(service.project(), &before);
    assert_eq!(service.snapshot().revision(), revision);
    assert_eq!(service.activation_status(), status);
    assert_eq!(service.transport().position(), cursor);
    service.undo(&policy, false).unwrap();
    assert!(
        !service.project().tracks()[2].chain()[0].enabled(),
        "rejected batch absent from history"
    );
    // Save while bypassed after settling the actual retained child.
    for _ in 0..16 {
        callback(&mut rt, &mut [0.0; BLOCK as usize * 2]);
    }
    service.transport().stop();
    drop(rt);
    let media_path = dir.path().join("media/proxy/t04.wav");
    std::fs::create_dir_all(media_path.parent().unwrap()).unwrap();
    let mut writer = hound::WavWriter::create(
        &media_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for &sample in &source {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    let saved = service.save_project(dir.path(), "au-bypass").unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let persisted = service.project().tracks()[2].chain()[0].clone();
    assert!(persisted.state_ref().is_some());
    assert!(!persisted.enabled());
    service.shutdown().unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project().tracks()[2].chain()[0], persisted);
    let media = PlaybackMedia::from([(
        MediaId::from_uuid(uid(MEDIA)),
        float_media::load_resident_wav_buffer(&media_path).unwrap(),
    )]);
    let mut reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let bypass = reopened.render_current(0, 2048).unwrap();
    for (i, frame) in bypass.samples.chunks_exact(2).enumerate() {
        let expected = i
            .checked_sub(raw + BLOCK as usize)
            .map_or(0.0, |at| source[at]);
        assert!((frame[0] - expected).abs() < 1e-6);
        assert!(
            (frame[1] - expected).abs() < 1e-6,
            "disk-reopened bypass must remain aligned dry"
        );
    }
    // Edit before first seek: reopening must not require a warm-up callback.
    reopened
        .apply_batch(
            Batch::new("resume reopened", vec![enable(true)]),
            context(5),
        )
        .unwrap();
    reopened.transport().play();
    let mut rt = reopened.take_rt_processor().unwrap();
    let mut audible = false;
    for _ in 0..20 {
        let mut out = [0.0; BLOCK as usize * 2];
        callback(&mut rt, &mut out);
        audible |= out.chunks_exact(2).any(|f| f[1].abs() > 1e-5);
    }
    assert!(audible);
    assert!(reopened.transport().position() > 0);
    assert_eq!(
        reopened.project().tracks()[2].chain()[0].params().get("0"),
        Some(&500.0)
    );
    drop(rt);
    reopened.shutdown().unwrap();
}

#[test]
#[ignore = "requires owned native Apple AU helper"]
fn music_apple_lowpass_public_bypass_red() {
    let mut service = service(vec![0.25; 8192]);
    service
        .apply_batch(
            Batch::new(
                "insert AU",
                vec![Command::InsertEffect(InsertEffect {
                    track: TrackId::from_uuid(uid(WET)),
                    instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
                    plugin_id: "au:aufx:lpas:appl".into(),
                    at: 0,
                })],
            ),
            context(1),
        )
        .unwrap();
    service
        .apply_batch(
            Batch::new(
                "bypass AU",
                vec![Command::SetEffectEnabled(SetEffectEnabled {
                    instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
                    enabled: false,
                })],
            ),
            context(2),
        )
        .expect("Music must admit actual stereo Apple lowpass EFFECT bypass");
    service.shutdown().unwrap();
}
