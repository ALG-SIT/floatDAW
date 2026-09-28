//! Mix Predictor v2 restore pairs (ADR-0093).
//!
//! A pair records the features of a perturbed render of one track and the
//! correction that returns it to the reference setting: unity volume on a
//! source normalized to its class loudness, centered pan, and flat `float.eq`.
//! The label is the negated perturbation, so it is a function
//! of the audio by construction — unlike the v1 `SynthesisPair`, whose label
//! was drawn independently of its input.

use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandPolicy, Db, EffectInstance, InstanceId, MediaAsset, MediaId,
    MediaStorageMode, MixerState, Pan, PermissionLevel, PluginBackendKind, PluginId, Project,
    ProjectId, ProjectMeta, SampleTime, SetEffectParam, SetTrackParam, StretchMode, TempoMap,
    TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState, TrackParam,
};
use float_dsp::AnalysisKind;
use float_dsp::mix_features::{MIX_CORRECTION_COUNT, MIX_FEATURE_COUNT, MIX_RESTORE_CONTRACT};
use float_engine::{EngineService, EngineServiceThread};
use float_media::MediaBuffer;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use uuid::Uuid;

use crate::sources::{SourceClass, synthesize};

/// Version of the [`MixRestorePair`] record layout.
pub const MIX_RESTORE_SCHEMA_VERSION: u32 = 1;

/// Sample rate of generated sources.
pub const SOURCE_SAMPLE_RATE: u32 = 48_000;
/// Length of generated sources: four seconds, well past the 400 ms LUFS gate.
pub const SOURCE_LENGTH_SAMPLES: usize = 4 * SOURCE_SAMPLE_RATE as usize;

/// Perturbation ranges (uniform, symmetric). Kept within the ranges the
/// runtime clamps to, so every label is reachable by a correction.
const VOLUME_RANGE_DB: f64 = 6.0;
const PAN_RANGE: f64 = 0.7;
const EQ_RANGE_DB: f64 = 4.0;
/// Share of rows rendered at the reference setting (label zero).
const UNPERTURBED_PROBABILITY: f64 = 0.1;
/// Level jitter around each class's reference loudness, in dB.
const REFERENCE_JITTER_DB: f64 = 1.5;
/// Description of the source a pair was rendered from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MixRestoreSource {
    /// Kind of track the source imitates.
    pub class: SourceClass,
    /// Integrated loudness the mono source was normalized to, in LUFS.
    pub reference_lufs: f64,
    /// Source sample rate.
    pub sample_rate: u32,
    /// Source length in samples.
    pub length_samples: u64,
}

/// Offset from the reference setting applied before rendering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MixPerturbation {
    /// Track volume, dB (reference 0).
    pub track_volume_db: f64,
    /// Track pan (reference 0).
    pub track_pan: f64,
    /// `float.eq` `low_gain_db` (reference 0).
    pub eq_low_gain_db: f64,
    /// `float.eq` `mid_gain_db` (reference 0).
    pub eq_mid_gain_db: f64,
}

impl MixPerturbation {
    /// Correction that undoes this perturbation, in `MIX_CORRECTION_NAMES` order.
    pub fn correction(&self) -> [f32; MIX_CORRECTION_COUNT] {
        [
            -self.track_volume_db as f32,
            -self.track_pan as f32,
            -self.eq_low_gain_db as f32,
            -self.eq_mid_gain_db as f32,
        ]
    }
}

/// One training row for Mix Predictor v2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MixRestorePair {
    /// Record layout version.
    pub schema_version: u32,
    /// Always [`MIX_RESTORE_CONTRACT`].
    pub contract: String,
    /// Seed of the source; rows sharing it must stay in the same data split.
    pub source_seed: u64,
    /// Index of this perturbation among the source's rows.
    pub variant: u32,
    /// Source description.
    pub source: MixRestoreSource,
    /// Applied perturbation.
    pub perturbation: MixPerturbation,
    /// `float_dsp::mix_features` of the perturbed render.
    pub features: Vec<f32>,
    /// Correction label (negated perturbation).
    pub target: Vec<f32>,
}

/// Errors raised while generating restore pairs.
#[derive(Debug, thiserror::Error)]
pub enum MixRestoreError {
    /// The source rendered too quietly to analyze.
    #[error("source {seed} variant {variant} rendered below the analysis silence floor")]
    Silent {
        /// Source seed.
        seed: u64,
        /// Variant index.
        variant: u32,
    },
    /// Project construction, engine, or rendering failed.
    #[error("{0}")]
    Engine(String),
}

fn engine_error(error: impl std::fmt::Display) -> MixRestoreError {
    MixRestoreError::Engine(error.to_string())
}

fn deterministic_uuid(prefix: u64, seed: u64) -> Uuid {
    Uuid::from_u128(((0x6d72_u128 << 16 | u128::from(prefix)) << 64) | u128::from(seed))
}

/// Generates `variants` perturbed rows of one procedural source.
///
/// # Errors
///
/// Returns an error when the project cannot be built or rendered, or when a
/// render is too quiet to analyze.
pub fn generate_source_pairs(
    source_seed: u64,
    variants: u32,
) -> Result<Vec<MixRestorePair>, MixRestoreError> {
    let mut rng = ChaCha8Rng::seed_from_u64(source_seed);
    let class = SourceClass::ALL[rng.gen_range(0..SourceClass::ALL.len())];
    let reference_lufs =
        class.reference_lufs() + rng.gen_range(-REFERENCE_JITTER_DB..REFERENCE_JITTER_DB);
    let mut samples = synthesize(class, &mut rng, SOURCE_SAMPLE_RATE, SOURCE_LENGTH_SAMPLES);
    normalize_to_lufs(&mut samples, reference_lufs, source_seed)?;

    let track_id = TrackId::from_uuid(deterministic_uuid(2, source_seed));
    let eq_id = InstanceId::from_uuid(deterministic_uuid(5, source_seed));
    let service = build_service(source_seed, samples, track_id, eq_id)?;
    let (service, rt) = EngineServiceThread::spawn(service).map_err(engine_error)?;
    drop(rt);

    let end = SOURCE_LENGTH_SAMPLES as u64;
    let mut pairs = Vec::with_capacity(variants as usize);
    for variant in 0..variants {
        let perturbation = if rng.gen_bool(UNPERTURBED_PROBABILITY) {
            MixPerturbation::default()
        } else {
            MixPerturbation {
                track_volume_db: rng.gen_range(-VOLUME_RANGE_DB..VOLUME_RANGE_DB),
                track_pan: rng.gen_range(-PAN_RANGE..PAN_RANGE),
                eq_low_gain_db: rng.gen_range(-EQ_RANGE_DB..EQ_RANGE_DB),
                eq_mid_gain_db: rng.gen_range(-EQ_RANGE_DB..EQ_RANGE_DB),
            }
        };
        // Unperturbed rows also render through a (no-op) draft, so every row
        // takes the same path.
        let context = ApplyContext::propose(
            Actor::AI {
                session_id: format!("mix-restore-{source_seed}"),
            },
            Timestamp::new(source_seed as i64),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
        );
        let batch = perturbation_batch(&perturbation, track_id, eq_id)?;
        let render = service
            .render_draft(batch, context, 0, end)
            .map_err(engine_error)?
            .1;
        let features =
            float_dsp::mix_features::extract_mix_features(&render.samples, 2, render.sample_rate)
                .ok_or(MixRestoreError::Silent {
                seed: source_seed,
                variant,
            })?;
        pairs.push(MixRestorePair {
            schema_version: MIX_RESTORE_SCHEMA_VERSION,
            contract: MIX_RESTORE_CONTRACT.to_owned(),
            source_seed,
            variant,
            source: MixRestoreSource {
                class,
                reference_lufs,
                sample_rate: SOURCE_SAMPLE_RATE,
                length_samples: SOURCE_LENGTH_SAMPLES as u64,
            },
            perturbation,
            features: features.to_vec(),
            target: perturbation.correction().to_vec(),
        });
    }
    debug_assert!(
        pairs
            .iter()
            .all(|pair| pair.features.len() == MIX_FEATURE_COUNT)
    );
    Ok(pairs)
}

fn perturbation_batch(
    perturbation: &MixPerturbation,
    track: TrackId,
    eq: InstanceId,
) -> Result<Batch, MixRestoreError> {
    let volume = Db::new(perturbation.track_volume_db).map_err(engine_error)?;
    let pan = Pan::new(perturbation.track_pan).map_err(engine_error)?;
    Ok(Batch::new(
        "mix-restore perturbation",
        vec![
            Command::SetTrackParam(SetTrackParam {
                track,
                value: TrackParam::Volume(volume),
            }),
            Command::SetTrackParam(SetTrackParam {
                track,
                value: TrackParam::Pan(pan),
            }),
            Command::SetEffectParam(SetEffectParam {
                instance: eq,
                param_id: "low_gain_db".to_owned(),
                value: perturbation.eq_low_gain_db,
            }),
            Command::SetEffectParam(SetEffectParam {
                instance: eq,
                param_id: "mid_gain_db".to_owned(),
                value: perturbation.eq_mid_gain_db,
            }),
        ],
    ))
}

/// Scales a mono source so its integrated loudness equals `target_lufs`.
fn normalize_to_lufs(
    samples: &mut [f32],
    target_lufs: f64,
    seed: u64,
) -> Result<(), MixRestoreError> {
    let measured =
        float_dsp::analyze_interleaved(samples, 1, SOURCE_SAMPLE_RATE, AnalysisKind::Loudness)
            .loudness
            .and_then(|loudness| loudness.integrated_lufs)
            .ok_or(MixRestoreError::Silent { seed, variant: 0 })?;
    let gain = 10.0_f64.powf((target_lufs - measured) / 20.0) as f32;
    for sample in samples.iter_mut() {
        *sample *= gain;
    }
    Ok(())
}

fn build_service(
    seed: u64,
    samples: Vec<f32>,
    track_id: TrackId,
    eq_id: InstanceId,
) -> Result<EngineService, MixRestoreError> {
    let project_id = ProjectId::from_uuid(deterministic_uuid(1, seed));
    let clip_id = ClipId::from_uuid(deterministic_uuid(3, seed));
    let media_id = MediaId::from_uuid(deterministic_uuid(4, seed));
    let length = SOURCE_LENGTH_SAMPLES as i64;

    let media = MediaBuffer::new(Arc::<[f32]>::from(samples), 1, SOURCE_SAMPLE_RATE)
        .map_err(engine_error)?;
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(length).map_err(engine_error)?,
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, length, StretchMode::None)
                .map_err(engine_error)?,
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .map_err(engine_error)?;
    let eq = EffectInstance::new(
        eq_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".to_owned(),
        },
        "eq-slot",
        0,
    );
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "Source",
        vec![clip],
        vec![eq],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            SOURCE_SAMPLE_RATE,
            TempoMap::constant(SOURCE_SAMPLE_RATE, 120.0).map_err(engine_error)?,
            TimeSignature::new(4, 4).map_err(engine_error)?,
        )
        .map_err(engine_error)?,
        vec![track],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/source.wav",
            "hash-source",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .map_err(engine_error)?;
    let mut media_map = HashMap::new();
    media_map.insert(media_id, media);
    EngineService::new(float_core::CommandBus::new(project), media_map, 32).map_err(engine_error)
}

/// Writes pairs as JSONL.
///
/// # Errors
///
/// Returns an error if serialization or writing fails.
pub fn write_mix_restore_jsonl<W: Write>(
    writer: &mut W,
    pairs: &[MixRestorePair],
) -> Result<(), std::io::Error> {
    for pair in pairs {
        writeln!(writer, "{}", serde_json::to_string(pair)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_are_deterministic_and_labelled_by_the_negated_perturbation() {
        let first = generate_source_pairs(3, 3).unwrap();
        assert_eq!(first, generate_source_pairs(3, 3).unwrap());
        for pair in &first {
            assert_eq!(pair.features.len(), MIX_FEATURE_COUNT);
            assert_eq!(pair.target, pair.perturbation.correction().to_vec());
            assert_eq!(pair.contract, MIX_RESTORE_CONTRACT);
        }
    }

    #[test]
    fn volume_perturbation_moves_loudness_one_to_one() {
        // Rows of one source differ only in the perturbation. Regressing
        // loudness on volume, |pan|, and both EQ gains isolates the volume
        // effect, which must be ~1 dB per dB for the label to be observable.
        let pairs = generate_source_pairs(5, 24).unwrap();
        let rows: Vec<[f64; 5]> = pairs
            .iter()
            .map(|pair| {
                let p = pair.perturbation;
                [
                    p.track_volume_db,
                    p.track_pan.abs(),
                    p.eq_low_gain_db,
                    p.eq_mid_gain_db,
                    1.0,
                ]
            })
            .collect();
        let loudness: Vec<f64> = pairs
            .iter()
            .map(|pair| f64::from(pair.features[0]))
            .collect();
        let coefficients = least_squares(&rows, &loudness);
        assert!(
            (0.95..=1.05).contains(&coefficients[0]),
            "loudness per dB of volume: {}",
            coefficients[0]
        );
    }

    /// Solves the normal equations of a small dense least-squares problem.
    fn least_squares<const N: usize>(rows: &[[f64; N]], y: &[f64]) -> [f64; N] {
        let mut a = [[0.0; N]; N];
        let mut b = [0.0; N];
        for (row, value) in rows.iter().zip(y) {
            for i in 0..N {
                b[i] += row[i] * value;
                for j in 0..N {
                    a[i][j] += row[i] * row[j];
                }
            }
        }
        for col in 0..N {
            let pivot = (col..N)
                .max_by(|x, y| a[*x][col].abs().total_cmp(&a[*y][col].abs()))
                .unwrap();
            a.swap(col, pivot);
            b.swap(col, pivot);
            for row in 0..N {
                if row != col {
                    let factor = a[row][col] / a[col][col];
                    let pivot_row = a[col];
                    for (value, pivot) in a[row].iter_mut().zip(pivot_row) {
                        *value -= factor * pivot;
                    }
                    b[row] -= factor * b[col];
                }
            }
        }
        std::array::from_fn(|i| b[i] / a[i][i])
    }
}
