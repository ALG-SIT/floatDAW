//! Post-edit verification (ADR-0110 "検証").
//!
//! The harness, not the model, measures the result. Measurements are facts
//! about the rendered signal over a stated range and revision; they do not
//! judge musical quality.

use serde::Serialize;
use serde_json::{Value, json};

/// Integrated loudness below which a render counts as silent.
const SILENT_LUFS: f64 = -70.0;
/// True peak below which a render counts as silent when loudness is undefined.
const SILENT_PEAK_DBTP: f64 = -60.0;
/// True peak at or above which the mix counts as clipping.
const CLIP_PEAK_DBTP: f64 = 0.0;
/// Loudness change that is reported as a warning.
const LOUDNESS_WARNING_LU: f64 = 6.0;

/// Outcome of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CheckStatus {
    /// The check passed.
    Pass,
    /// The check found a problem.
    Fail,
    /// The check could not be measured.
    Unavailable,
}

/// One verification finding.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Check {
    /// What was checked.
    pub name: String,
    /// Result.
    pub status: CheckStatus,
    /// Short explanation with the measured values.
    pub detail: String,
    /// Revision, range, and fidelity of the measurement behind the check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
}

/// The facts of one render that the checks use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Levels {
    /// Integrated loudness, when defined.
    pub integrated_lufs: Option<f64>,
    /// True peak.
    pub true_peak_dbtp: Option<f64>,
    /// Revision that was rendered.
    pub revision: Option<u64>,
    /// Whether the render ran at full fidelity and was not truncated.
    pub reliable: bool,
}

impl Levels {
    /// Extracts the levels from an `analyze_project`, `analyze_audio`, or
    /// preview result (`analysis` at the top level).
    pub(crate) fn from_result(result: &Value) -> Self {
        Self::from_parts(
            result.get("analysis").unwrap_or(&Value::Null),
            result,
            result
                .get("revision")
                .or_else(|| result.get("source_revision"))
                .and_then(Value::as_u64),
        )
    }

    /// Extracts the proposed side of a `compare_preview` result.
    pub(crate) fn from_proposed(result: &Value) -> Self {
        let proposed = result.get("proposed").unwrap_or(&Value::Null);
        Self::from_parts(
            proposed.get("analysis").unwrap_or(&Value::Null),
            proposed,
            None,
        )
    }

    fn from_parts(analysis: &Value, envelope: &Value, revision: Option<u64>) -> Self {
        let loudness = analysis.get("loudness").unwrap_or(&Value::Null);
        let full = envelope.pointer("/fidelity/status").and_then(Value::as_str) == Some("full");
        let truncated = envelope.get("truncated").and_then(Value::as_bool) == Some(true);
        let frames = analysis.get("frames").and_then(Value::as_u64).unwrap_or(0);
        Self {
            integrated_lufs: loudness.get("integrated_lufs").and_then(Value::as_f64),
            true_peak_dbtp: loudness.get("true_peak_dbtp").and_then(Value::as_f64),
            revision,
            reliable: full && !truncated && frames > 0,
        }
    }

    fn silent(&self) -> bool {
        match (self.integrated_lufs, self.true_peak_dbtp) {
            (Some(lufs), _) => lufs < SILENT_LUFS,
            (None, Some(peak)) => peak < SILENT_PEAK_DBTP,
            (None, None) => true,
        }
    }

    pub(crate) fn describe(&self) -> String {
        let lufs = self
            .integrated_lufs
            .map_or_else(|| "n/a".to_owned(), |value| format!("{value:.1} LUFS"));
        let peak = self
            .true_peak_dbtp
            .map_or_else(|| "n/a".to_owned(), |value| format!("{value:.1} dBTP"));
        format!("{lufs}, {peak}")
    }
}

/// Returns whether a measurement contains usable, full-fidelity audio data.
///
/// `compare_preview` must contain reliable measurements for both sides of the
/// comparison. Call this with the original tool result before compacting it;
/// compact summaries omit the frame count needed to establish reliability.
pub(crate) fn measurement_completed(result: &Value) -> bool {
    if result.get("base").is_some() || result.get("proposed").is_some() {
        return result
            .get("base")
            .is_some_and(|base| Levels::from_result(base).reliable)
            && result
                .get("proposed")
                .is_some_and(|proposed| Levels::from_result(proposed).reliable);
    }

    Levels::from_result(result).reliable
}

/// Checks that an edited or new part is audible when rendered alone.
pub(crate) fn check_part_audible(name: &str, part: Option<Levels>) -> Check {
    match part {
        Some(levels) if levels.reliable && !levels.silent() => Check {
            name: format!("part_audible:{name}"),
            status: CheckStatus::Pass,
            detail: format!("{name} alone: {}", levels.describe()),
            evidence: None,
        },
        Some(levels) if levels.reliable => Check {
            name: format!("part_audible:{name}"),
            status: CheckStatus::Fail,
            detail: format!(
                "{name} is silent when rendered alone ({}). Check its instrument, notes, mute, and gain.",
                levels.describe()
            ),
            evidence: None,
        },
        _ => Check {
            name: format!("part_audible:{name}"),
            status: CheckStatus::Unavailable,
            detail: format!("{name} could not be rendered at full fidelity."),
            evidence: None,
        },
    }
}

/// Checks one changed track over a precise half-open sample range.
pub(crate) fn check_part_range_audible(
    name: &str,
    start_sample: u64,
    end_sample: u64,
    part: Option<Levels>,
) -> Check {
    let mut check = check_part_audible(name, part);
    check.name = format!("{}:{start_sample}..{end_sample}", check.name);
    check.detail = format!("{} (samples {start_sample}..{end_sample})", check.detail);
    check
}

/// Compares the mix after the edits with the mix before them.
pub(crate) fn check_mix(before: Option<Levels>, after: Option<Levels>) -> Vec<Check> {
    let Some(after) = after.filter(|levels| levels.reliable) else {
        return vec![Check {
            name: "mix".into(),
            status: CheckStatus::Unavailable,
            detail: "The edited mix could not be rendered at full fidelity.".into(),
            evidence: None,
        }];
    };
    let before = before.filter(|levels| levels.reliable);
    let mut checks = Vec::new();
    let clipped_before = before
        .and_then(|levels| levels.true_peak_dbtp)
        .is_some_and(|peak| peak >= CLIP_PEAK_DBTP);
    match after.true_peak_dbtp {
        Some(peak) if peak >= CLIP_PEAK_DBTP && !clipped_before => checks.push(Check {
            name: "mix_peak".into(),
            status: CheckStatus::Fail,
            detail: format!(
                "The edits made the mix clip: true peak {peak:.1} dBTP (before: {}). Lower the gain of the changed tracks.",
                before.map_or_else(|| "n/a".to_owned(), |levels| levels.describe())
            ),
            evidence: None,
        }),
        Some(peak) => checks.push(Check {
            name: "mix_peak".into(),
            status: CheckStatus::Pass,
            detail: if clipped_before {
                format!("The mix already clipped before these edits; true peak now {peak:.1} dBTP.")
            } else {
                format!("True peak {peak:.1} dBTP.")
            },
            evidence: None,
        }),
        None => checks.push(Check {
            name: "mix_peak".into(),
            status: CheckStatus::Unavailable,
            detail: "True peak was not reported.".into(),
            evidence: None,
        }),
    }
    if after.silent() {
        checks.push(Check {
            name: "mix_audible".into(),
            status: CheckStatus::Fail,
            detail: format!("The edited mix is silent ({}).", after.describe()),
            evidence: None,
        });
    }
    if let (Some(old), Some(new)) = (
        before.and_then(|levels| levels.integrated_lufs),
        after.integrated_lufs,
    ) && (new - old).abs() > LOUDNESS_WARNING_LU
    {
        // A large change can be what the user asked for, so it is reported,
        // not failed.
        checks.push(Check {
            name: "mix_loudness_change".into(),
            status: CheckStatus::Pass,
            detail: format!(
                "Warning: integrated loudness changed by {:+.1} LU ({old:.1} -> {new:.1} LUFS). Confirm this was intended.",
                new - old
            ),
            evidence: None,
        });
    }
    checks
}

/// Summary of all checks.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Verification {
    /// Individual findings.
    pub checks: Vec<Check>,
}

impl Verification {
    /// Whether any check failed.
    pub(crate) fn failed(&self) -> bool {
        self.checks
            .iter()
            .any(|check| check.status == CheckStatus::Fail)
    }

    /// Whether any check could not be measured.
    pub(crate) fn unavailable(&self) -> bool {
        self.checks
            .iter()
            .any(|check| check.status == CheckStatus::Unavailable)
    }

    /// Text sent back to the model when a check failed.
    pub(crate) fn failure_feedback(&self) -> String {
        let problems = self
            .checks
            .iter()
            .filter(|check| check.status == CheckStatus::Fail)
            .map(|check| format!("- {}", check.detail))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "The harness verified the edits and found problems:\n{problems}\nFix them with the tools, then call finish again. If the result is intended, explain why in finish."
        )
    }

    /// JSON form for artifacts and traces.
    pub(crate) fn to_value(&self) -> Value {
        json!({"checks": self.checks, "failed": self.failed(), "unavailable": self.unavailable()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(lufs: Option<f64>, peak: f64) -> Levels {
        Levels {
            integrated_lufs: lufs,
            true_peak_dbtp: Some(peak),
            revision: Some(3),
            reliable: true,
        }
    }

    #[test]
    fn reads_levels_only_from_full_fidelity_untruncated_renders() {
        let result = json!({
            "revision": 4,
            "truncated": false,
            "fidelity": {"status": "full"},
            "analysis": {"frames": 48000, "loudness": {"integrated_lufs": -14.0, "true_peak_dbtp": -1.0}}
        });
        let parsed = Levels::from_result(&result);
        assert!(parsed.reliable);
        assert_eq!(parsed.revision, Some(4));
        let mut degraded = result.clone();
        degraded["fidelity"]["status"] = json!("degraded");
        assert!(!Levels::from_result(&degraded).reliable);
        let compare = json!({"proposed": result});
        assert!(Levels::from_proposed(&compare).reliable);
    }

    #[test]
    fn measurement_completion_requires_full_nonempty_untruncated_audio() {
        let full = json!({
            "truncated": false,
            "fidelity": {"status": "full"},
            "analysis": {
                "frames": 48000,
                "loudness": {"integrated_lufs": -14.0, "true_peak_dbtp": -1.0}
            }
        });
        assert!(measurement_completed(&full));

        let mut truncated = full.clone();
        truncated["truncated"] = json!(true);
        assert!(!measurement_completed(&truncated));

        let mut degraded = full.clone();
        degraded["fidelity"]["status"] = json!("degraded");
        assert!(!measurement_completed(&degraded));

        let mut empty = full.clone();
        empty["analysis"]["frames"] = json!(0);
        assert!(!measurement_completed(&empty));

        // LUFS is undefined for digital silence; that alone does not mean the
        // analysis failed when frames and peak data are present.
        let mut undefined_lufs = full;
        undefined_lufs["analysis"]["loudness"]["integrated_lufs"] = Value::Null;
        assert!(measurement_completed(&undefined_lufs));
    }

    #[test]
    fn compare_measurement_requires_reliable_base_and_proposed_results() {
        let full = json!({
            "truncated": false,
            "fidelity": {"status": "full"},
            "analysis": {
                "frames": 48000,
                "loudness": {"integrated_lufs": -14.0, "true_peak_dbtp": -1.0}
            }
        });
        assert!(measurement_completed(&json!({
            "base": full,
            "proposed": full
        })));

        let mut degraded = full.clone();
        degraded["fidelity"]["status"] = json!("degraded");
        assert!(!measurement_completed(&json!({
            "base": full,
            "proposed": degraded
        })));
        assert!(!measurement_completed(&json!({"proposed": full})));
    }

    #[test]
    fn a_silent_new_part_fails_even_when_the_mix_is_loud() {
        let check = check_part_audible("Counter", Some(levels(None, -120.0)));
        assert_eq!(check.status, CheckStatus::Fail);
        let mix = check_mix(
            Some(levels(Some(-14.0), -1.0)),
            Some(levels(Some(-14.0), -1.0)),
        );
        assert!(mix.iter().all(|check| check.status == CheckStatus::Pass));
    }

    #[test]
    fn new_clipping_fails_but_existing_clipping_and_loudness_changes_only_warn() {
        let new_clip = check_mix(
            Some(levels(Some(-14.0), -1.0)),
            Some(levels(Some(-12.0), 0.4)),
        );
        assert!(
            new_clip
                .iter()
                .any(|check| check.status == CheckStatus::Fail)
        );
        let old_clip = check_mix(Some(levels(Some(-9.0), 0.5)), Some(levels(Some(-9.0), 0.6)));
        assert!(
            old_clip
                .iter()
                .all(|check| check.status != CheckStatus::Fail)
        );
        let louder = check_mix(
            Some(levels(Some(-20.0), -6.0)),
            Some(levels(Some(-12.0), -1.0)),
        );
        assert!(louder.iter().all(|check| check.status != CheckStatus::Fail));
        assert!(louder.iter().any(|check| check.detail.contains("+8.0 LU")));
    }

    #[test]
    fn missing_measurements_are_unavailable_not_passing() {
        let verification = Verification {
            checks: check_mix(None, None),
        };
        assert!(verification.unavailable());
        assert!(!verification.failed());
    }

    #[test]
    fn changed_part_check_records_the_measured_sample_range() {
        let check =
            check_part_range_audible("Lead", 48_000, 96_000, Some(levels(Some(-18.0), -8.0)));
        assert_eq!(check.name, "part_audible:Lead:48000..96000");
        assert!(check.detail.contains("samples 48000..96000"));
    }
}
