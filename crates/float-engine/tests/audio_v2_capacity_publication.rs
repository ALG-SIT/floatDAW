//! Service admission regression through the actual NullBackend callback.

use std::sync::Arc;

use float_core::{
    Actor, AddClip, AddTrack, ApplyContext, AudioClipContent, Batch, ClipContent, ClipExtent,
    ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db, EffectInstance,
    MediaAsset, MediaId, MediaStorageMode, MixerState, PluginBackendKind, PluginId, Project,
    ProjectId, ProjectMeta, SampleTime, SetEffectParam, StretchMode, TimeSignature, Timestamp,
    Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    AudioBackendAdapter, EngineService, EngineServiceError, GraphCompileError, NullBackend,
    PlaybackMedia, StreamRequest,
};
use float_media::MediaBuffer;
use uuid::Uuid;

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

#[test]
fn service_capacity_rejection_keeps_published_playback_and_batch_history_unchanged() {
    let sample_rate = 48_000;
    let media_id = MediaId::from_uuid(uid(0x7101));
    let wet_id = TrackId::from_uuid(uid(0x7103));
    let mut retained_effect = EffectInstance::new(
        float_core::InstanceId::from_uuid(uid(0x7104)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "compressor",
        0,
    );
    retained_effect.set_param("threshold_db".into(), 0.0);
    retained_effect.set_param("ratio".into(), 1.0);
    retained_effect.set_param("makeup_gain_db".into(), 0.0);
    let clip = |n| {
        float_core::Clip::new(
            ClipId::from_uuid(uid(n)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(100_000).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 100_000, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let latency_effect = EffectInstance::new(
        float_core::InstanceId::from_uuid(uid(0x7109)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "test.latency".into(),
        },
        "latency",
        65_537,
    );
    let wet = Track::from_parts(
        wet_id,
        TrackKind::Audio,
        "wet",
        vec![clip(0x7106)],
        vec![latency_effect, retained_effect],
        vec![],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uid(0x7107)),
        sample_rate,
        float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![wet],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/capacity.wav",
            "capacity-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Arc<[f32]> = Arc::from(vec![0.25_f32; 100_000]);
    let media =
        PlaybackMedia::from([(media_id, MediaBuffer::new(source, 1, sample_rate).unwrap())]);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(sample_rate, 256), rt.into_callback())
        .unwrap();
    let mut output = [0.0_f32; 512];
    for _ in 0..260 {
        stream.process_block(&mut output).unwrap();
    }
    let reference = output;
    assert!(reference.iter().any(|sample| sample.abs() > 0.01));
    let original_revision = service.revision();
    let before = service.snapshot();
    let original_generation = before.graph_generation();
    let original_history = before.history().len();

    let dry_track = TrackId::from_uuid(uid(0x710a));
    let parameter = Command::SetEffectParam(SetEffectParam {
        instance: float_core::InstanceId::from_uuid(uid(0x7104)),
        param_id: "threshold_db".into(),
        value: -30.0,
    });
    let error = service
        .apply_batch(
            Batch::new(
                "capacity rejection",
                vec![
                    parameter,
                    Command::AddTrack(AddTrack {
                        id: dry_track,
                        kind: TrackKind::Audio,
                        name: "dry".into(),
                    }),
                    Command::AddClip(AddClip {
                        track: dry_track,
                        clip: ClipId::from_uuid(uid(0x710b)),
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        extent: ClipExtent::samples(100_000).unwrap(),
                        content: ClipContent::Audio(
                            AudioClipContent::new(
                                media_id,
                                SampleTime::ZERO,
                                100_000,
                                StretchMode::None,
                            )
                            .unwrap(),
                        ),
                    }),
                ],
            ),
            context(2),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        EngineServiceError::Graph(GraphCompileError::PdcCapacityExceeded {
            required_frames: 65_537,
            capacity_frames: 65_536
        })
    ));
    assert_eq!(service.revision(), original_revision);
    assert_eq!(service.project().tracks().len(), 1);
    assert_eq!(
        service
            .plugin_instance_revision(float_core::InstanceId::from_uuid(uid(0x7104)))
            .graph_generation,
        original_generation
    );
    let after_rejection = service.snapshot();
    assert_eq!(after_rejection.history().len(), original_history);

    let mut after = [0.0_f32; 512];
    stream.process_block(&mut after).unwrap();
    assert!(after.iter().any(|sample| sample.abs() > 0.01));
    let max_waveform_delta = after
        .iter()
        .zip(reference)
        .map(|(after, before)| (after - before).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_waveform_delta < 0.01,
        "the rejected batch must keep the active waveform in its pre-edit range; max delta={max_waveform_delta}"
    );
    assert_eq!(service.snapshot().graph_generation(), original_generation);
    assert_eq!(service.transport().position(), 66_816);
    drop(stream);
    service.shutdown().unwrap();
}
