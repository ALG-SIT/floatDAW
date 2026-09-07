//! v3 §8.3 local-first: Export feature metrics under explicit opt-in policy.
//!
//! Under local-first principles, user data is strictly private.
//! Sharing is a voluntary "donation" and only occurs when `opt_in` is explicitly set to true.

use float_core::{Batch, CreativeIntentId, PreferenceAction};
use float_dsp::AnalysisSummary;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Granularity of exported feature data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Granularity {
    /// Contains only measured features (AnalysisSummary and PreferenceAction),
    /// excluding command parameters, raw projects, and raw audio.
    MeasurementsOnly,
    /// Contains measured features plus the applied command batch (parameter modifications).
    MeasurementsPlusBatch,
    /// Full trajectory: Contains measured features, command batch, and trajectory metadata
    /// (UUIDs, session details, and timestamps).
    FullTrajectory,
}

/// Anonymization mode for identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Anonymization {
    /// Keep original identifiers as-is.
    None,
    /// Hash identifiers deterministically via Blake3.
    Hash,
    /// Drop identifiers completely (set to None).
    Drop,
}

/// Export policy specifying user authorization and scoping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportPolicy {
    /// Must be explicitly set to true to allow any export.
    pub opt_in: bool,
    /// Scoping granularity.
    pub granularity: Granularity,
    /// Anonymization policy.
    pub anonymize: Anonymization,
}

impl Default for ExportPolicy {
    fn default() -> Self {
        Self {
            opt_in: false,                              // Default is opt-out
            granularity: Granularity::MeasurementsOnly, // Default is minimal granularity
            anonymize: Anonymization::Hash,             // Default is anonymizing IDs
        }
    }
}

/// An export-ready unified record for features donation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedRecord {
    /// Schema version for future compatibility, starting at 1.
    pub schema_version: u32,

    /// Measured features before application. Included in all granularities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_features: Option<AnalysisSummary>,

    /// Measured features after application and derived delta. Included in all granularities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_features: Option<SharedOutputFeatures>,

    /// Preference action label if available. Included in all granularities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preference_label: Option<PreferenceAction>,

    /// Command parameters applied. Included in `MeasurementsPlusBatch` and `FullTrajectory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_batch: Option<Batch>,

    /// Trajectory metadata. Included only in `FullTrajectory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SharedMetadata>,
}

/// Output features wrapper for shared bundle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedOutputFeatures {
    /// Full measured analysis after applying the command batch.
    pub analysis_after: AnalysisSummary,
    /// Derived feature delta.
    pub delta: SharedAnalysisDelta,
}

/// Analysis metrics delta between after and before states.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedAnalysisDelta {
    /// Integrated LUFS delta.
    pub integrated_lufs: Option<f64>,
    /// Maximum short-term LUFS delta.
    pub max_short_term_lufs: Option<f64>,
    /// True-peak dBTP delta.
    pub true_peak_dbtp: Option<f64>,
    /// Spectral centroid delta in Hz.
    pub spectral_centroid_hz: Option<f64>,
    /// Crest-factor delta in dB.
    pub crest_factor_db: Option<f64>,
    /// Low-band RMS energy delta in dBFS.
    pub low_db: Option<f64>,
    /// Low-mid-band RMS energy delta in dBFS.
    pub low_mid_db: Option<f64>,
    /// Mid-band RMS energy delta in dBFS.
    pub mid_db: Option<f64>,
    /// High-mid-band RMS energy delta in dBFS.
    pub high_mid_db: Option<f64>,
    /// High-band RMS energy delta in dBFS.
    pub high_db: Option<f64>,
    /// Change in the number of detected silence intervals.
    pub silence_interval_count: Option<i64>,
    /// Change in the number of detected clipping intervals.
    pub clipping_interval_count: Option<i64>,
}

/// Trajectory metadata wrapper.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedMetadata {
    /// Source pipeline descriptor ("synthetic_a" or "real_trajectory_b").
    pub source_type: String,
    /// Synthetic generation seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Draft ID of this step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_id: Option<String>,
    /// Parent draft ID of this step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_draft_id: Option<String>,
    /// Stable creative intent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_ref: Option<String>,
    /// AI session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Millisecond timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<i64>,
}

impl SharedAnalysisDelta {
    /// Computes delta between two analysis summaries (after - before).
    pub fn between(before: &AnalysisSummary, after: &AnalysisSummary) -> Self {
        let before_loudness = before.loudness.as_ref();
        let after_loudness = after.loudness.as_ref();
        let before_spectrum = before.spectrum.as_ref();
        let after_spectrum = after.spectrum.as_ref();
        let before_diagnostics = before.diagnostics.as_ref();
        let after_diagnostics = after.diagnostics.as_ref();

        Self {
            integrated_lufs: option_delta(
                before_loudness.and_then(|v| v.integrated_lufs),
                after_loudness.and_then(|v| v.integrated_lufs),
            ),
            max_short_term_lufs: option_delta(
                before_loudness.and_then(|v| v.max_short_term_lufs),
                after_loudness.and_then(|v| v.max_short_term_lufs),
            ),
            true_peak_dbtp: pair_delta(
                before_loudness.map(|v| v.true_peak_dbtp),
                after_loudness.map(|v| v.true_peak_dbtp),
            ),
            spectral_centroid_hz: pair_delta(
                before_spectrum.map(|v| v.centroid_hz),
                after_spectrum.map(|v| v.centroid_hz),
            ),
            crest_factor_db: pair_delta(
                before_spectrum.map(|v| v.crest_factor_db),
                after_spectrum.map(|v| v.crest_factor_db),
            ),
            low_db: pair_delta(
                before_spectrum.map(|v| v.bands.low_db),
                after_spectrum.map(|v| v.bands.low_db),
            ),
            low_mid_db: pair_delta(
                before_spectrum.map(|v| v.bands.low_mid_db),
                after_spectrum.map(|v| v.bands.low_mid_db),
            ),
            mid_db: pair_delta(
                before_spectrum.map(|v| v.bands.mid_db),
                after_spectrum.map(|v| v.bands.mid_db),
            ),
            high_mid_db: pair_delta(
                before_spectrum.map(|v| v.bands.high_mid_db),
                after_spectrum.map(|v| v.bands.high_mid_db),
            ),
            high_db: pair_delta(
                before_spectrum.map(|v| v.bands.high_db),
                after_spectrum.map(|v| v.bands.high_db),
            ),
            silence_interval_count: count_delta(
                before_diagnostics.map(|v| v.silence.len()),
                after_diagnostics.map(|v| v.silence.len()),
            ),
            clipping_interval_count: count_delta(
                before_diagnostics.map(|v| v.clipping.len()),
                after_diagnostics.map(|v| v.clipping.len()),
            ),
        }
    }
}

fn option_delta(before: Option<f64>, after: Option<f64>) -> Option<f64> {
    pair_delta(before, after)
}

fn pair_delta(before: Option<f64>, after: Option<f64>) -> Option<f64> {
    Some(after? - before?)
}

fn count_delta(before: Option<usize>, after: Option<usize>) -> Option<i64> {
    Some(after? as i64 - before? as i64)
}

/// Helper for anonymizing string identifiers.
pub fn anonymize_string(val: &str, policy: Anonymization) -> Option<String> {
    match policy {
        Anonymization::None => Some(val.to_owned()),
        Anonymization::Hash => Some(blake3::hash(val.as_bytes()).to_hex().to_string()),
        Anonymization::Drop => None,
    }
}

/// Helper for anonymizing UUID identifiers.
pub fn anonymize_uuid(val: Uuid, policy: Anonymization) -> Option<String> {
    match policy {
        Anonymization::None => Some(val.to_string()),
        Anonymization::Hash => Some(
            blake3::hash(val.to_string().as_bytes())
                .to_hex()
                .to_string(),
        ),
        Anonymization::Drop => None,
    }
}

/// Helper for anonymizing creative intent IDs.
pub fn anonymize_intent(val: CreativeIntentId, policy: Anonymization) -> Option<String> {
    anonymize_uuid(val.as_uuid(), policy)
}

/// Recursively anonymizes identifiers, user-visible text, and media references in a batch.
///
/// Required UUID relationships are replaced deterministically in both `Hash` and `Drop`
/// modes so the exported command remains structurally useful without exposing source IDs.
pub fn anonymize_batch(batch: &Batch, policy: Anonymization) -> Batch {
    if policy == Anonymization::None {
        return batch.clone();
    }
    let mut value = serde_json::to_value(batch).expect("Batch serialization is infallible");
    redact_value(&mut value, None, policy);
    serde_json::from_value(value).expect("anonymized Batch preserves its schema")
}

fn redact_value(value: &mut serde_json::Value, key: Option<&str>, policy: Anonymization) {
    match value {
        serde_json::Value::Array(values) => {
            for value in values {
                redact_value(value, key, policy);
            }
        }
        serde_json::Value::Object(values) => {
            for (key, value) in values {
                redact_value(value, Some(key), policy);
            }
        }
        serde_json::Value::String(text) => {
            if let Ok(uuid) = Uuid::parse_str(text) {
                *text = pseudonymous_uuid(uuid);
            } else if key.is_some_and(is_sensitive_command_field) || looks_like_path(text) {
                *text = match policy {
                    Anonymization::None => unreachable!(),
                    Anonymization::Hash => blake3::hash(text.as_bytes()).to_hex().to_string(),
                    Anonymization::Drop => "[redacted]".to_owned(),
                };
            }
        }
        _ => {}
    }
}

fn pseudonymous_uuid(uuid: Uuid) -> String {
    let digest = blake3::hash(uuid.as_bytes());
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    Uuid::from_bytes(bytes).to_string()
}

fn is_sensitive_command_field(key: &str) -> bool {
    matches!(
        key,
        "label"
            | "name"
            | "original_ref"
            | "proxy_ref"
            | "stable_slot_id"
            | "statement"
            | "description"
            | "session_id"
            | "hash"
    )
}

fn looks_like_path(value: &str) -> bool {
    value.contains('/') || value.contains('\\')
}

/// Exports local refine journal records to shared features, subject to the export policy.
/// Returns an empty Vec if `policy.opt_in` is false (Local-First gate).
pub fn export_journal_records(
    records: &[crate::JournalRecord],
    policy: &ExportPolicy,
) -> Vec<SharedRecord> {
    if !policy.opt_in {
        return Vec::new();
    }

    records
        .iter()
        .map(|rec| {
            let input_features = rec.analysis_before.clone();
            let output_features = rec.analysis_after.clone().map(|after| {
                let delta = if let Some(ref before) = rec.analysis_before {
                    SharedAnalysisDelta::between(before, &after)
                } else {
                    SharedAnalysisDelta {
                        integrated_lufs: None,
                        max_short_term_lufs: None,
                        true_peak_dbtp: None,
                        spectral_centroid_hz: None,
                        crest_factor_db: None,
                        low_db: None,
                        low_mid_db: None,
                        mid_db: None,
                        high_mid_db: None,
                        high_db: None,
                        silence_interval_count: None,
                        clipping_interval_count: None,
                    }
                };
                SharedOutputFeatures {
                    analysis_after: after,
                    delta,
                }
            });

            let preference_label = Some(rec.preference);

            let command_batch = match policy.granularity {
                Granularity::MeasurementsOnly => None,
                Granularity::MeasurementsPlusBatch | Granularity::FullTrajectory => {
                    Some(anonymize_batch(&rec.batch, policy.anonymize))
                }
            };

            let metadata = match policy.granularity {
                Granularity::MeasurementsOnly | Granularity::MeasurementsPlusBatch => None,
                Granularity::FullTrajectory => {
                    let draft_id = anonymize_uuid(rec.draft_id, policy.anonymize);
                    let parent_draft_id = rec
                        .parent_draft_id
                        .and_then(|p| anonymize_uuid(p, policy.anonymize));
                    let intent_ref = rec
                        .intent_ref
                        .and_then(|i| anonymize_intent(i, policy.anonymize));
                    let session_id = anonymize_string(&rec.session_id, policy.anonymize);
                    let timestamp_ms = match policy.anonymize {
                        Anonymization::None => Some(rec.timestamp_ms),
                        Anonymization::Hash | Anonymization::Drop => None,
                    };

                    Some(SharedMetadata {
                        source_type: "real_trajectory_b".to_owned(),
                        seed: None,
                        draft_id,
                        parent_draft_id,
                        intent_ref,
                        session_id,
                        timestamp_ms,
                    })
                }
            };

            SharedRecord {
                schema_version: 1,
                input_features,
                output_features,
                preference_label,
                command_batch,
                metadata,
            }
        })
        .collect()
}
