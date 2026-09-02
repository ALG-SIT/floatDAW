//! 0082: every foreign plug-in backend can be forced unavailable so agents can verify the
//! degraded (bypassed) path without owning an SDK, a bundle, or a host machine.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{DisabledPluginBackends, GraphCompiler, PlaybackMedia};
use float_media::MediaBuffer;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;

fn effect(id: u128, backend: PluginBackendKind, plugin: &str) -> EffectInstance {
    EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(id)),
        PluginId {
            backend,
            id: plugin.to_owned(),
        },
        format!("slot-{id}"),
        0,
    )
}

fn project_with_chain(chain: Vec<EffectInstance>) -> (Project, PlaybackMedia) {
    let media = MediaId::from_uuid(Uuid::from_u128(82_001));
    let samples: Vec<f32> = (0..4_800)
        .map(|i| ((i % 100) as f32 / 100.0) - 0.5)
        .collect();
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(82_002)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(samples.len() as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media,
                SampleTime::ZERO,
                samples.len() as i64,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        TrackId::from_uuid(Uuid::from_u128(82_003)),
        TrackKind::Audio,
        "degrade",
        vec![clip],
        chain,
        Vec::new(),
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![track],
        MixerState::default(),
        vec![MediaAsset::new(
            media,
            None,
            "media/proxy/degrade.wav".to_owned(),
            "hash-degrade".to_owned(),
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let mut playback = HashMap::new();
    playback.insert(
        media,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 1, SAMPLE_RATE).unwrap(),
    );
    (project, playback)
}

#[test]
fn parse_accepts_lists_and_all() {
    assert_eq!(
        DisabledPluginBackends::parse("clap, VST3"),
        DisabledPluginBackends {
            clap: true,
            vst3: true,
            au: false
        }
    );
    assert_eq!(
        DisabledPluginBackends::parse("all"),
        DisabledPluginBackends::ALL
    );
    assert_eq!(
        DisabledPluginBackends::parse("nonsense"),
        DisabledPluginBackends::NONE
    );
    assert!(!DisabledPluginBackends::ALL.contains(PluginBackendKind::BuiltIn));
}

#[test]
fn disabled_backends_degrade_to_bypass_and_the_graph_still_renders_audio() {
    for (backend, plugin) in [
        (PluginBackendKind::Clap, "org.example.clap-gain"),
        (PluginBackendKind::Vst3, "dev.steinberg.again"),
        (PluginBackendKind::Au, "aufx:gain:demo"),
    ] {
        let (project, media) = project_with_chain(vec![effect(82_010, backend, plugin)]);
        let graph = GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::ALL)
            .compile(&project, &media, 1)
            .unwrap_or_else(|error| panic!("{backend:?} must compile degraded: {error}"));
        assert!(
            graph
                .warnings()
                .iter()
                .any(|warning| warning.code == "plugin_unavailable"),
            "{backend:?}: bypass must be reported as plugin_unavailable"
        );
        let mut output = vec![0.0_f32; 512];
        graph.render_offline_block(0, &mut output);
        assert!(
            output.iter().any(|sample| sample.abs() > 0.1),
            "{backend:?}: the degraded graph must still pass the dry signal"
        );
        assert!(output.iter().all(|sample| sample.is_finite()));
    }
}

#[test]
fn builtin_effects_are_never_disabled() {
    let (project, media) = project_with_chain(vec![effect(
        82_020,
        PluginBackendKind::BuiltIn,
        "float.delay",
    )]);
    let graph = GraphCompiler::new()
        .with_disabled_backends(DisabledPluginBackends::ALL)
        .compile(&project, &media, 1)
        .unwrap();
    assert!(
        !graph
            .warnings()
            .iter()
            .any(|warning| warning.code == "plugin_unavailable"),
        "built-ins must stay available under a full bypass set"
    );
}
