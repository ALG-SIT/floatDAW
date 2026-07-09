//! v3 §7 Partner validation metrics implementation.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use float_core::{PreferenceAction, RefineRouting};
use float_persist::{JournalRecord, read_journal_log};

/// Refinement convergence length distribution statistics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConvergenceLengthDistribution {
    /// Number of adopted creative intents.
    pub count: usize,
    /// Mean refinement length.
    pub mean: f64,
    /// 50th percentile (median) refinement length.
    pub p50: f64,
    /// 90th percentile refinement length.
    pub p90: f64,
    /// 95th percentile refinement length.
    pub p95: f64,
    /// 99th percentile refinement length.
    pub p99: f64,
}

/// Refinement routing type distribution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RoutingDistribution {
    /// Count of Replace routings.
    pub replace_count: usize,
    /// Count of Extend routings.
    pub extend_count: usize,
    /// Count of Adjust routings.
    pub adjust_count: usize,
    /// Ratio of Replace routings to total routings.
    pub replace_rate: f64,
    /// Ratio of Extend routings to total routings.
    pub extend_rate: f64,
    /// Ratio of Adjust routings to total routings.
    pub adjust_rate: f64,
}

/// Creative intent rephrase/retry frequency.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RephraseFrequency {
    /// Total unique creative intents proposed.
    pub total_intents: usize,
    /// Number of rephrased (re-proposed) intents.
    pub rephrase_count: usize,
    /// Mean rephrase count per intent.
    pub mean_rephrases: f64,
}

/// User preference action rates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreferenceRates {
    /// Count of Adopted outcomes.
    pub adopted_count: usize,
    /// Count of Rejected outcomes.
    pub rejected_count: usize,
    /// Count of Refined outcomes.
    pub refined_count: usize,
    /// Count of Abandoned outcomes.
    pub abandoned_count: usize,
    /// Total preference count.
    pub total_count: usize,
    /// Ratio of Adopted outcomes.
    pub adopted_rate: f64,
    /// Ratio of Rejected outcomes.
    pub rejected_rate: f64,
    /// Ratio of Refined outcomes.
    pub refined_rate: f64,
    /// Ratio of Abandoned outcomes.
    pub abandoned_rate: f64,
}

/// Ownership proxy metrics derived from the journal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OwnershipProxyMetrics {
    /// Average ratio of human-guided refines to total drafts in adopted intent sequences.
    pub human_involvement_ratio: f64,
}

/// Full suite of partner validation metrics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PartnerMetrics {
    /// Refinement convergence length distribution statistics.
    pub convergence_length: ConvergenceLengthDistribution,
    /// Refinement routing type distribution.
    pub routing: RoutingDistribution,
    /// Creative intent rephrase/retry frequency.
    pub rephrase: RephraseFrequency,
    /// User preference action rates.
    pub preference: PreferenceRates,
    /// Ownership proxy metrics.
    pub ownership: OwnershipProxyMetrics,
}

impl Default for PartnerMetrics {
    fn default() -> Self {
        Self {
            convergence_length: ConvergenceLengthDistribution {
                count: 0,
                mean: 0.0,
                p50: 0.0,
                p90: 0.0,
                p95: 0.0,
                p99: 0.0,
            },
            routing: RoutingDistribution {
                replace_count: 0,
                extend_count: 0,
                adjust_count: 0,
                replace_rate: 0.0,
                extend_rate: 0.0,
                adjust_rate: 0.0,
            },
            rephrase: RephraseFrequency {
                total_intents: 0,
                rephrase_count: 0,
                mean_rephrases: 0.0,
            },
            preference: PreferenceRates {
                adopted_count: 0,
                rejected_count: 0,
                refined_count: 0,
                abandoned_count: 0,
                total_count: 0,
                adopted_rate: 0.0,
                rejected_rate: 0.0,
                refined_rate: 0.0,
                abandoned_rate: 0.0,
            },
            ownership: OwnershipProxyMetrics {
                human_involvement_ratio: 0.0,
            },
        }
    }
}

/// Calculates partner validation metrics from the refinement journal located in the project directory.
pub fn calculate_partner_metrics(project_dir: impl AsRef<Path>) -> PartnerMetrics {
    let log = read_journal_log(project_dir);
    if log.records.is_empty() {
        return PartnerMetrics::default();
    }
    calculate_metrics_from_records(&log.records)
}

/// Calculates partner validation metrics from a slice of journal records.
pub fn calculate_metrics_from_records(records: &[JournalRecord]) -> PartnerMetrics {
    if records.is_empty() {
        return PartnerMetrics::default();
    }

    // 1. Convergence Length and Ownership Proxy metrics
    let mut refine_lengths = Vec::new();
    let mut adopted_ratios = Vec::new();

    for record in records {
        if record.preference == PreferenceAction::Adopted {
            let mut length = 0;
            let mut current_parent = record.parent_draft_id;

            while let Some(parent_id) = current_parent {
                if let Some(parent_record) = records.iter().find(|r| r.draft_id == parent_id) {
                    length += 1;
                    current_parent = parent_record.parent_draft_id;
                } else {
                    break;
                }
            }
            refine_lengths.push(length);

            let ratio = (length as f64) / ((length + 1) as f64);
            adopted_ratios.push(ratio);
        }
    }

    let conv_count = refine_lengths.len();
    let conv_mean = if conv_count > 0 {
        refine_lengths.iter().sum::<usize>() as f64 / conv_count as f64
    } else {
        0.0
    };

    let (p50, p90, p95, p99) = if conv_count > 0 {
        let mut sorted = refine_lengths.clone();
        sorted.sort_unstable();

        let get_quantile = |q: f64| -> f64 {
            let idx = (conv_count - 1) as f64 * q;
            let low = idx.floor() as usize;
            let high = idx.ceil() as usize;
            let frac = idx - idx.floor();
            (sorted[low] as f64) * (1.0 - frac) + (sorted[high] as f64) * frac
        };

        (
            get_quantile(0.50),
            get_quantile(0.90),
            get_quantile(0.95),
            get_quantile(0.99),
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };

    let human_involvement_ratio = if !adopted_ratios.is_empty() {
        adopted_ratios.iter().sum::<f64>() / adopted_ratios.len() as f64
    } else {
        0.0
    };

    // 2. Routing Distribution
    let mut replace_count = 0;
    let mut extend_count = 0;
    let mut adjust_count = 0;

    for record in records {
        if let Some(routing) = record.routing {
            match routing {
                RefineRouting::Replace => replace_count += 1,
                RefineRouting::Extend => extend_count += 1,
                RefineRouting::Adjust => adjust_count += 1,
            }
        }
        if let PreferenceAction::Refined(routing) = record.preference {
            match routing {
                RefineRouting::Replace => replace_count += 1,
                RefineRouting::Extend => extend_count += 1,
                RefineRouting::Adjust => adjust_count += 1,
            }
        }
    }

    let total_routing = replace_count + extend_count + adjust_count;
    let (replace_rate, extend_rate, adjust_rate) = if total_routing > 0 {
        (
            replace_count as f64 / total_routing as f64,
            extend_count as f64 / total_routing as f64,
            adjust_count as f64 / total_routing as f64,
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    // 3. Rephrase Frequency
    let mut proposal_counts = HashMap::new();
    let mut rephrase_count = 0;
    let mut unique_intents = HashSet::new();

    for record in records {
        if record.parent_draft_id.is_none()
            && let Some(intent) = record.intent_ref
        {
            unique_intents.insert(intent);
            let entry = proposal_counts.entry(intent).or_insert(0);
            if *entry > 0 {
                rephrase_count += 1;
            }
            *entry += 1;
        }
    }

    let total_intents = unique_intents.len();
    let mean_rephrases = if total_intents > 0 {
        rephrase_count as f64 / total_intents as f64
    } else {
        0.0
    };

    // 4. Preference Rates
    let mut adopted_count = 0;
    let mut rejected_count = 0;
    let mut refined_count = 0;
    let mut abandoned_count = 0;

    for record in records {
        match record.preference {
            PreferenceAction::Adopted => adopted_count += 1,
            PreferenceAction::Rejected => rejected_count += 1,
            PreferenceAction::Refined(_) => refined_count += 1,
            PreferenceAction::Abandoned => abandoned_count += 1,
        }
    }

    let total_count = adopted_count + rejected_count + refined_count + abandoned_count;
    let (adopted_rate, rejected_rate, refined_rate, abandoned_rate) = if total_count > 0 {
        (
            adopted_count as f64 / total_count as f64,
            rejected_count as f64 / total_count as f64,
            refined_count as f64 / total_count as f64,
            abandoned_count as f64 / total_count as f64,
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };

    PartnerMetrics {
        convergence_length: ConvergenceLengthDistribution {
            count: conv_count,
            mean: conv_mean,
            p50,
            p90,
            p95,
            p99,
        },
        routing: RoutingDistribution {
            replace_count,
            extend_count,
            adjust_count,
            replace_rate,
            extend_rate,
            adjust_rate,
        },
        rephrase: RephraseFrequency {
            total_intents,
            rephrase_count,
            mean_rephrases,
        },
        preference: PreferenceRates {
            adopted_count,
            rejected_count,
            refined_count,
            abandoned_count,
            total_count,
            adopted_rate,
            rejected_rate,
            refined_rate,
            abandoned_rate,
        },
        ownership: OwnershipProxyMetrics {
            human_involvement_ratio,
        },
    }
}
