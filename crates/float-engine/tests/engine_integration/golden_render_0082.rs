//! 0082 golden WAV regression: deterministic projects rendered offline through the same
//! compiler/graph code as RT are compared against reference WAVs checked into
//! `tests/golden/`. A DSP change that alters the output fails here with the exact frame and
//! magnitude of the first divergence, so an agent can tell "intended change" from "regression".
//!
//! Regenerate references deliberately with `FLOAT_UPDATE_GOLDEN=1 cargo test -p float-engine
//! --test engine_integration golden_render_0082::` and review the resulting diff in the PR.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{
    Actor, AddAutomationPoint, ApplyContext, AudioClipContent, Batch, Clip, ClipContent,
    ClipExtent, ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState, Pan,
    PermissionLevel, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
    SetTrackParam, StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
    TrackParam,
};
use float_engine::{EngineService, PlaybackMedia};
use float_media::MediaBuffer;
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
/// Quarter second keeps each reference under 100 KB while covering effect tails and ramps.
const RENDER_FRAMES: u64 = 12_000;
/// Cross-platform float rounding (FFT, resampling, fused multiply-add) stays far below this;
/// a real DSP change is orders of magnitude larger.
const TOLERANCE: f32 = 2.0e-4;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
    )
}

/// Deterministic source: 220 Hz sine with a 3 Hz tremolo and a short click at frame 100.
fn source_samples() -> Vec<f32> {
    (0..SAMPLE_RATE as usize / 2)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            let tremolo = 0.75 + 0.25 * (2.0 * std::f32::consts::PI * 3.0 * t).sin();
            let sine = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.4 * tremolo;
            if i == 100 { 0.9 } else { sine }
        })
        .collect()
}

fn effect(instance: u128, plugin: &str, params: &[(&str, f64)]) -> EffectInstance {
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(id(instance)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: plugin.to_owned(),
        },
        format!("slot-{instance}"),
        0,
    );
    for (name, value) in params {
        effect.set_param((*name).to_owned(), *value);
    }
    effect
}

fn build(chain: Vec<EffectInstance>, mix: TrackMixState) -> (Project, PlaybackMedia, TrackId) {
    let media = MediaId::from_uuid(id(9_001));
    let samples = source_samples();
    let clip = Clip::new(
        ClipId::from_uuid(id(9_002)),
        ClipPlacement::Absolute {
            start: SampleTime::new(240).unwrap(),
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
    let track_id = TrackId::from_uuid(id(9_003));
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "golden",
        vec![clip],
        chain,
        Vec::new(),
        mix,
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(9_000)),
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
            "media/proxy/golden.wav".to_owned(),
            "hash-golden".to_owned(),
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let mut playback = HashMap::new();
    playback.insert(
        media,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 1, SAMPLE_RATE).unwrap(),
    );
    (project, playback, track_id)
}

fn render(project: Project, media: PlaybackMedia, edits: Vec<Command>) -> Vec<f32> {
    let mut service = EngineService::new(CommandBus::new(project), media, 64).unwrap();
    if !edits.is_empty() {
        service
            .apply_batch(Batch::new("golden edits", edits), context(1))
            .unwrap();
    }
    let render = service
        .render_project(service.project(), 0, RENDER_FRAMES)
        .unwrap();
    assert!(
        render.warnings.is_empty(),
        "golden scenarios must compile without bypassed effects: {:?}",
        render.warnings
    );
    drop(service.take_rt_processor());
    service.shutdown().unwrap();
    render.samples
}

fn write_reference(path: &Path, samples: &[f32]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 2,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn read_reference(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).unwrap_or_else(|error| {
        panic!(
            "missing golden {} ({error}); run with FLOAT_UPDATE_GOLDEN=1",
            path.display()
        )
    });
    reader.samples::<f32>().map(Result::unwrap).collect()
}

fn check(name: &str, rendered: &[f32]) {
    let path = golden_dir().join(format!("{name}.wav"));
    if std::env::var_os("FLOAT_UPDATE_GOLDEN").is_some() {
        write_reference(&path, rendered);
        eprintln!("golden updated: {}", path.display());
        return;
    }
    assert!(
        rendered.iter().all(|sample| sample.is_finite()),
        "{name}: render produced non-finite samples"
    );
    assert!(
        rendered.iter().any(|sample| sample.abs() > 0.05),
        "{name}: render is silent; the scenario no longer exercises the graph"
    );
    let reference = read_reference(&path);
    assert_eq!(
        reference.len(),
        rendered.len(),
        "{name}: reference length changed (render range or channel count differs)"
    );
    let mut max_diff = 0.0_f32;
    let mut first_divergence = None;
    for (index, (a, b)) in rendered.iter().zip(&reference).enumerate() {
        let diff = (a - b).abs();
        if diff > max_diff {
            max_diff = diff;
        }
        if diff > TOLERANCE && first_divergence.is_none() {
            first_divergence = Some(index / 2);
        }
    }
    assert!(
        first_divergence.is_none(),
        "{name}: output diverged from tests/golden/{name}.wav at frame {} (max |diff| = {max_diff:e}, tolerance {TOLERANCE:e}). \
         If the change is intended, regenerate with FLOAT_UPDATE_GOLDEN=1 and review the WAV diff in the PR.",
        first_divergence.unwrap()
    );
}

#[test]
fn golden_dry_clip_with_fader_and_pan() {
    let (project, media, track) = build(Vec::new(), TrackMixState::default());
    let edits = vec![
        Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Volume(Db::new(-6.0).unwrap()),
        }),
        Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Pan(Pan::new(-0.5).unwrap()),
        }),
    ];
    check("dry_fader_pan", &render(project, media, edits));
}

#[test]
fn golden_builtin_delay_and_compressor_chain() {
    let (project, media, _) = build(
        vec![
            effect(
                9_010,
                "float.delay",
                &[("time_ms", 90.0), ("feedback", 0.35), ("mix", 0.4)],
            ),
            effect(
                9_011,
                "float.comp",
                &[("threshold_db", -18.0), ("ratio", 4.0)],
            ),
        ],
        TrackMixState::default(),
    );
    check("delay_comp_chain", &render(project, media, Vec::new()));
}

#[test]
fn golden_fader_automation_ramp() {
    let (project, media, track) = build(Vec::new(), TrackMixState::default());
    let target = format!("track:{}:fader", track.as_uuid());
    let edits = vec![
        Command::AddAutomationPoint(AddAutomationPoint {
            target: target.clone(),
            at: ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            value: -30.0,
            curve: None,
        }),
        Command::AddAutomationPoint(AddAutomationPoint {
            target,
            at: ClipPlacement::Absolute {
                start: SampleTime::new(RENDER_FRAMES as i64).unwrap(),
            },
            value: 0.0,
            curve: None,
        }),
    ];
    check("fader_automation_ramp", &render(project, media, edits));
}
