//! Engine-side dispatch characterization for foreign stages on ordinary Bus sends.

#![cfg(debug_assertions)]

use std::{collections::HashMap, sync::Arc};

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, SendRoute,
    StretchMode, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{GraphCompiler, PlaybackMedia, take_foreign_stage_execution_trace};
use float_media::MediaBuffer;
use uuid::Uuid;

const SR: u32 = 48_000;
fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}
fn tid(value: u128) -> TrackId {
    TrackId::from_uuid(id(value))
}
fn mid(value: u128) -> MediaId {
    MediaId::from_uuid(id(value))
}
fn iid(value: u128) -> InstanceId {
    InstanceId::from_uuid(id(value))
}

fn clip(track: u128, media: MediaId) -> Clip {
    Clip::new(
        ClipId::from_uuid(id(track)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, 64, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

#[test]
fn ordinary_bus_join_has_two_engine_dispatches_at_expected_block_positions() {
    let media = mid(0xf601);
    let first = tid(0xf602);
    let second = tid(0xf603);
    let bus = tid(0xf604);
    let foreign = iid(0xf605);
    let sources = [first, second].map(|track| {
        Track::from_parts(
            track,
            TrackKind::Audio,
            "Impulse source",
            vec![clip(track.as_uuid().as_u128(), media)],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        )
    });
    let mut effect = EffectInstance::new(
        foreign,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".into(),
        },
        "delayed gain",
        32,
    );
    effect.set_param("gain".into(), 1.0);
    let bus_track = Track::from_parts(
        bus,
        TrackKind::Bus,
        "Bus",
        Vec::new(),
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let sends = [first, second]
        .map(|source| SendRoute {
            source,
            destination: bus,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        })
        .to_vec();
    let tempo = float_core::TempoMap::constant(SR, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(0xf606)),
        SR,
        tempo,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let assets = [MediaAsset::new(
        media,
        None,
        "media/proxy/trace.wav",
        "trace",
        MediaStorageMode::CopiedOriginal,
    )];
    let project = Project::new(
        meta,
        vec![sources[0].clone(), sources[1].clone(), bus_track],
        MixerState::with_sends(None, sends),
        assets.to_vec(),
    )
    .unwrap();
    let mut impulse = [0.0_f32; 64];
    impulse[0] = 0.5;
    let playback: PlaybackMedia = HashMap::from([(
        media,
        MediaBuffer::new(Arc::<[f32]>::from(impulse), 1, SR).unwrap(),
    )]);
    let graph = GraphCompiler::new()
        .compile(&project, &playback, 1)
        .unwrap();

    let mut output = vec![0.0_f32; 256 * 2];
    graph.render_offline_block(0, &mut output);
    let mut expected = vec![0.0_f32; output.len()];
    expected[160 * 2] = 2.0;
    expected[160 * 2 + 1] = 2.0;
    assert_eq!(
        output, expected,
        "the summed waveform is present only at frame 160"
    );

    let mut calls = take_foreign_stage_execution_trace()
        .into_iter()
        .filter(|(instance, _, _)| *instance == foreign)
        .collect::<Vec<_>>();
    calls.sort_by_key(|(_, start, _)| *start);
    assert_eq!(calls, vec![(foreign, 0, 128), (foreign, 128, 128)]);
    // This proves engine dispatch count and timeline position. The sandbox's vendor
    // process callback count is private to its worker and is not observable here.
}
