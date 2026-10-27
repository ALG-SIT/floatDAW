//! Strict offline render planning, readiness gates, provenance manifest, and revision fences.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Runtime readiness of a required plugin or media asset.
pub enum Readiness {
    /// Readiness was explicitly confirmed.
    ReadyConfirmed,
    /// Readiness was inferred heuristically.
    ReadyHeuristic,
    /// Readiness could not be confirmed.
    ReadyUnconfirmed,
    /// Required media or plugin is unavailable.
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Signal point represented by a requested render stem.
pub enum StemMode {
    /// Source before track processing.
    DrySource,
    /// Track output after track effects.
    PostTrackFx,
    /// Bus output.
    BusOutput,
    /// Contribution into the mix.
    MixContribution,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Policy for flushing post-range processing state.
pub enum TailPolicy {
    /// Process this many frames after the requested content range.
    FixedFrames(u64),
}
#[derive(Clone, Debug, PartialEq, Eq)]
/// Failure reasons returned by render planning and completion validation.
pub enum RenderError {
    /// Requested range is empty or preroll begins after it.
    InvalidRange,
    /// Checked signed or unsigned arithmetic overflowed.
    ArithmeticOverflow,
    /// Readiness requires an explicit override.
    ReadinessRejected,
    /// Required plugin or media is unavailable.
    Unavailable,
    /// A degraded render condition was detected.
    Degraded(&'static str),
    /// Actual frame count differs from the planned count.
    LengthMismatch,
    /// Render did not reach complete status or output hash.
    Incomplete,
    /// Requested project revision was not applied through transition completion.
    RevisionMismatch,
    /// Manifest omits a required provenance or render configuration claim.
    InvalidManifest,
}

/// Requested half-open signed content range and render compensation parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderRequest {
    /// Inclusive start of the requested content range.
    pub start: i64,
    /// Exclusive end of the requested content range.
    pub end: i64,
    /// Content position from which DSP history is prepared.
    pub preroll_start: i64,
    /// Planned endpoint latency in frames.
    pub latency_frames: u64,
    /// Tail policy after the requested content range.
    pub tail: TailPolicy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// Checked processing and output lengths for one render request.
pub struct RenderPlan {
    /// Requested content start.
    pub requested_start: i64,
    /// Requested content end, exclusive.
    pub requested_end: i64,
    /// Signed processing start including latency priming.
    pub process_start: i64,
    /// Signed processing end including latency and tail flush.
    pub process_end: i64,
    /// Frames discarded before requested output begins.
    pub trim_start_frames: u64,
    /// Exact expected output length.
    pub output_frames: u64,
}

impl RenderRequest {
    /// Computes checked processing and final output frame bounds.
    pub fn plan(self) -> Result<RenderPlan, RenderError> {
        if self.end <= self.start || self.preroll_start > self.start {
            return Err(RenderError::InvalidRange);
        }
        let length = i128::from(self.end) - i128::from(self.start);
        let output_frames = u64::try_from(length)
            .map_err(|_| RenderError::ArithmeticOverflow)?
            .checked_add(self.tail.frames())
            .ok_or(RenderError::ArithmeticOverflow)?;
        let latency =
            i64::try_from(self.latency_frames).map_err(|_| RenderError::ArithmeticOverflow)?;
        // Process content from the requested preroll origin. Latency is removed from
        // the final selection by starting the output trim at requested_start + L.
        let process_start = self.preroll_start;
        let process_end = self
            .end
            .checked_add(latency)
            .and_then(|v| v.checked_add(i64::try_from(self.tail.frames()).ok()?))
            .ok_or(RenderError::ArithmeticOverflow)?;
        Ok(RenderPlan {
            requested_start: self.start,
            requested_end: self.end,
            process_start,
            process_end,
            trim_start_frames: self
                .start
                .checked_sub(self.preroll_start)
                .and_then(|v| v.checked_add(latency))
                .and_then(|v| u64::try_from(v).ok())
                .ok_or(RenderError::ArithmeticOverflow)?,
            output_frames,
        })
    }
}
impl TailPolicy {
    /// Returns the finite tail length.
    pub fn frames(self) -> u64 {
        match self {
            Self::FixedFrames(n) => n,
        }
    }
}

/// Strict policy: uncertain readiness requires a recorded explicit override.
pub fn validate_readiness(
    states: &[Readiness],
    allow_unconfirmed: bool,
) -> Result<(), RenderError> {
    for state in states {
        match state {
            Readiness::ReadyConfirmed => {}
            Readiness::ReadyHeuristic | Readiness::ReadyUnconfirmed if allow_unconfirmed => {}
            Readiness::ReadyHeuristic | Readiness::ReadyUnconfirmed => {
                return Err(RenderError::ReadinessRejected);
            }
            Readiness::Unavailable => return Err(RenderError::Unavailable),
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
/// Reproducibility, readiness, quality, and provenance claims for a completed render.
pub struct RenderManifest {
    /// Project revision.
    pub project_revision: u64,
    /// Project semantic hash.
    pub project_semantic_hash: String,
    /// Plan hash.
    pub plan_hash: String,
    /// Engine build.
    pub engine_build: String,
    /// Compiler identity and dependency lock digest.
    pub compiler_and_dependency_lock: String,
    /// Os.
    pub os: String,
    /// Instruction set and SIMD policy used by the render.
    pub isa_and_simd_policy: String,
    /// Sample rate.
    pub sample_rate: u32,
    /// Channel layout.
    pub channel_layout: Vec<String>,
    /// Internal precision.
    pub internal_precision: String,
    /// Render processing mode and quantum.
    pub process_mode: String,
    /// Render block size in frames.
    pub quantum: u32,
    /// Range start.
    pub range_start: i64,
    /// Range end.
    pub range_end: i64,
    /// Preroll policy.
    pub preroll_policy: String,
    /// Latency plan hash.
    pub latency_plan_hash: String,
    /// Tail policy.
    pub tail_policy: TailPolicy,
    /// Stem mode.
    pub stem_mode: StemMode,
    /// Stem reconstruction guaranteed.
    pub stem_reconstruction_guaranteed: bool,
    /// Plugin identities.
    pub plugin_identities: Vec<String>,
    /// Structured plugin identities including format, vendor, binary, ABI, and state digests.
    pub plugins: Vec<PluginIdentity>,
    /// Media hashes.
    pub media_hashes: Vec<String>,
    /// Asset references required by the snapshot but unavailable at render time.
    pub missing_assets: Vec<String>,
    /// Readiness.
    pub readiness: Vec<Readiness>,
    /// Per-plugin and media readiness observations supporting the readiness states.
    pub readiness_evidence: Vec<String>,
    /// Readiness override.
    pub readiness_override: bool,
    /// Evidence explaining an explicit readiness override.
    pub readiness_override_evidence: Option<String>,
    /// Fallback intervals.
    pub fallback_intervals: Vec<(i64, i64)>,
    /// Dropped events.
    pub dropped_events: u64,
    /// Plugin underruns.
    pub plugin_underruns: u64,
    /// Event loss.
    pub event_loss: bool,
    /// Non finite samples.
    pub non_finite_samples: u64,
    /// Xrun count.
    pub xrun_count: u64,
    /// Output frames.
    pub output_frames: u64,
    /// Output hash.
    pub output_hash: Option<String>,
    /// Output format.
    pub output_format: String,
    /// Completion status.
    pub completion_status: String,
    /// Provenance.
    pub provenance: BTreeMap<String, String>,
    /// Seed policy and effective seed for deterministic sources.
    pub random_seed: Option<String>,
    /// Dither policy used during output conversion.
    pub dither_policy: String,
    /// Warnings emitted during processing.
    pub warnings: Vec<String>,
    /// Explicit render overrides and their evidence.
    pub overrides: Vec<String>,
}

/// Machine-readable identity for one processor in the rendered snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginIdentity {
    /// Plugin format identifier.
    pub format: String,
    /// Vendor identity.
    pub vendor: String,
    /// Plugin version.
    pub version: String,
    /// Binary digest and algorithm label.
    pub binary_hash: String,
    /// Host/plugin ABI identifier.
    pub abi: String,
    /// Serialized state digest and algorithm label.
    pub state_hash: String,
}

/// Rejects any strict render defect; xrun count is diagnostic and independent.
pub fn validate_completion(
    manifest: &RenderManifest,
    expected_frames: u64,
) -> Result<(), RenderError> {
    if manifest.sample_rate == 0
        || manifest.quantum == 0
        || manifest.range_end <= manifest.range_start
        || [
            manifest.project_semantic_hash.as_str(),
            manifest.plan_hash.as_str(),
            manifest.engine_build.as_str(),
            manifest.compiler_and_dependency_lock.as_str(),
            manifest.os.as_str(),
            manifest.isa_and_simd_policy.as_str(),
            manifest.internal_precision.as_str(),
            manifest.process_mode.as_str(),
            manifest.preroll_policy.as_str(),
            manifest.latency_plan_hash.as_str(),
            manifest.output_format.as_str(),
        ]
        .iter()
        .any(|v| v.trim().is_empty())
        || manifest.channel_layout.is_empty()
        || manifest.channel_layout.iter().any(|v| v.trim().is_empty())
        || manifest
            .plugin_identities
            .iter()
            .any(|v| v.trim().is_empty())
        || manifest.plugins.iter().any(|p| {
            [
                p.format.as_str(),
                p.vendor.as_str(),
                p.version.as_str(),
                p.binary_hash.as_str(),
                p.abi.as_str(),
                p.state_hash.as_str(),
            ]
            .iter()
            .any(|v| v.trim().is_empty())
        })
        || manifest.media_hashes.iter().any(|v| v.trim().is_empty())
        || manifest
            .readiness_evidence
            .iter()
            .any(|v| v.trim().is_empty())
        || manifest.output_format.trim().is_empty()
        || manifest.dither_policy.trim().is_empty()
        || manifest
            .random_seed
            .as_deref()
            .is_none_or(|v| v.trim().is_empty())
        || manifest.warnings.iter().any(|v| v.trim().is_empty())
        || manifest.overrides.iter().any(|v| v.trim().is_empty())
        || manifest.provenance.is_empty()
        || manifest
            .provenance
            .iter()
            .any(|(k, v)| k.trim().is_empty() || v.trim().is_empty())
    {
        return Err(RenderError::InvalidManifest);
    }
    let range_frames =
        u64::try_from(i128::from(manifest.range_end) - i128::from(manifest.range_start))
            .map_err(|_| RenderError::InvalidRange)?;
    let manifest_frames = range_frames
        .checked_add(manifest.tail_policy.frames())
        .ok_or(RenderError::ArithmeticOverflow)?;
    if manifest.output_frames != manifest_frames || expected_frames != manifest_frames {
        return Err(RenderError::LengthMismatch);
    }
    validate_readiness(&manifest.readiness, manifest.readiness_override)?;
    if manifest.readiness_override
        && manifest
            .readiness_override_evidence
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(RenderError::Degraded("readiness override evidence missing"));
    }
    if !manifest.fallback_intervals.is_empty() {
        return Err(RenderError::Degraded("fallback"));
    }
    if !manifest.missing_assets.is_empty() {
        return Err(RenderError::Degraded("missing media"));
    }
    if manifest.plugin_underruns != 0 {
        return Err(RenderError::Degraded("plugin underrun"));
    }
    if manifest.event_loss || manifest.dropped_events != 0 {
        return Err(RenderError::Degraded("event loss"));
    }
    if manifest.non_finite_samples != 0 {
        return Err(RenderError::Degraded("non-finite output"));
    }
    if manifest.output_frames != expected_frames {
        return Err(RenderError::LengthMismatch);
    }
    if manifest.completion_status.trim() != "completed"
        || manifest
            .output_hash
            .as_deref()
            .is_none_or(|h| h.trim().is_empty())
    {
        return Err(RenderError::Incomplete);
    }
    Ok(())
}

/// Rejects a false additive-reconstruction claim for stems through a nonlinear master.
pub fn validate_stem_reconstruction(
    mode: StemMode,
    claimed_guarantee: bool,
    has_nonlinear_master: bool,
) -> Result<(), RenderError> {
    if mode == StemMode::MixContribution && claimed_guarantee && has_nonlinear_master {
        return Err(RenderError::Degraded(
            "nonlinear master prevents additive stem guarantee",
        ));
    }
    Ok(())
}

/// Revision/transition fence for capture after an edit receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RevisionFence {
    /// Revision requested by the edit operation.
    pub requested_revision: u64,
    /// Revision reported as applied by the engine.
    pub applied_revision: u64,
    /// Whether the graph transition completed before capture.
    pub transition_complete: bool,
}
impl RevisionFence {
    /// Rejects capture until the exact revision is active and transition is complete.
    pub fn validate(self) -> Result<(), RenderError> {
        if self.requested_revision != self.applied_revision || !self.transition_complete {
            Err(RenderError::RevisionMismatch)
        } else {
            Ok(())
        }
    }
}

/// Couples the revision receipt to the exact content interval accepted for capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureRangeFence {
    /// Revision activation receipt.
    pub revision: RevisionFence,
    /// Planned signed content interval.
    pub plan: RenderPlan,
    /// Actual capture start, inclusive.
    pub captured_start: i64,
    /// Actual capture end, exclusive.
    pub captured_end: i64,
}

impl CaptureRangeFence {
    /// Rejects capture whose content bounds or revision differ from the request.
    pub fn validate(self) -> Result<(), RenderError> {
        self.revision.validate()?;
        if self.captured_start != self.plan.requested_start
            || self.captured_end != self.plan.requested_end
        {
            return Err(RenderError::InvalidRange);
        }
        Ok(())
    }
}
