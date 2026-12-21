//! ADR-0140: a project saved with the retired `clap:float.eq` / `clap:float.comp`
//! ids must load as the built-in processors and actually process audio.
//!
//! Before the migration those ids compiled to a `plugin_unavailable` bypass, so
//! the slots played as passthrough. After a save/load roundtrip the same chain
//! must render bit-identically to a chain built from `builtin:` ids with the
//! same parameters, and audibly differ from the dry signal.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, ProjectRevision, SampleTime,
    StretchMode, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{GraphCompiler, PlaybackMedia};
use float_media::MediaBuffer;
use float_persist::{deserialize_project_json, serialize_project_json};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const FRAMES: usize = 4_096;

fn chain(backend: PluginBackendKind) -> Vec<EffectInstance> {
    let mut eq = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(140_010)),
        PluginId {
            backend,
            id: "float.eq".to_owned(),
        },
        "slot-eq",
        0,
    );
    eq.set_param("low_gain_db".to_owned(), -12.0);
    eq.set_param("high_gain_db".to_owned(), 9.0);
    let mut comp = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(140_011)),
        PluginId {
            backend,
            id: "float.comp".to_owned(),
        },
        "slot-comp",
        1,
    );
    comp.set_param("threshold_db".to_owned(), -30.0);
    comp.set_param("ratio".to_owned(), 8.0);
    vec![eq, comp]
}

fn project_with_chain(chain: Vec<EffectInstance>) -> (Project, PlaybackMedia) {
    let media = MediaId::from_uuid(Uuid::from_u128(140_001));
    let samples: Vec<f32> = (0..FRAMES)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            0.6 * (std::f32::consts::TAU * 80.0 * t).sin()
                + 0.3 * (std::f32::consts::TAU * 6_000.0 * t).sin()
        })
        .collect();
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(140_002)),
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
        TrackId::from_uuid(Uuid::from_u128(140_003)),
        TrackKind::Audio,
        "legacy",
        vec![clip],
        chain,
        Vec::new(),
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(140)),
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
            "media/proxy/legacy.wav".to_owned(),
            "hash-legacy".to_owned(),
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

fn render(project: &Project, media: &PlaybackMedia) -> (Vec<f32>, Vec<&'static str>) {
    let graph = GraphCompiler::new().compile(project, media, 1).unwrap();
    let warnings = graph.warnings().iter().map(|w| w.code).collect();
    let mut output = vec![0.0_f32; FRAMES * 2];
    graph.render_offline_block(0, &mut output);
    assert!(output.iter().all(|sample| sample.is_finite()));
    (output, warnings)
}

#[test]
fn legacy_clap_stand_ins_process_audio_after_load() {
    let (dry, media) = project_with_chain(Vec::new());
    let (dry_out, _) = render(&dry, &media);

    let (legacy, _) = project_with_chain(chain(PluginBackendKind::Clap));
    let (legacy_out, legacy_warnings) = render(&legacy, &media);
    assert!(
        !legacy_warnings.is_empty() && legacy_out == dry_out,
        "unmigrated stand-ins must be the passthrough this ADR fixes: {legacy_warnings:?}"
    );

    let bytes = serialize_project_json(&legacy, ProjectRevision::new(1), "0.5.0").unwrap();
    let loaded = deserialize_project_json(&bytes).unwrap();
    let migrated = loaded.project();
    assert!(
        migrated.tracks()[0]
            .chain()
            .iter()
            .all(|effect| effect.plugin_id().backend == PluginBackendKind::BuiltIn)
    );
    let (migrated_out, migrated_warnings) = render(migrated, &media);
    assert!(migrated_warnings.is_empty(), "{migrated_warnings:?}");

    let (builtin, _) = project_with_chain(chain(PluginBackendKind::BuiltIn));
    let (builtin_out, _) = render(&builtin, &media);
    assert_eq!(
        migrated_out, builtin_out,
        "migrated chain must render exactly like the built-in chain with the same parameters"
    );

    let difference = migrated_out
        .iter()
        .zip(&dry_out)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        difference > 0.05,
        "migrated EQ and compressor must change the signal (max diff {difference})"
    );
}
