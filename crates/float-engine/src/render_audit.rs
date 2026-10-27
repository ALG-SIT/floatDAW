//! Read-only provenance and measured-coverage snapshot for a compiled render graph.

/// Read-only snapshot of the compiled graph's latency plan and covered counters.
///
/// Counter values are cumulative for the lifetime of one graph. Compare snapshots
/// taken immediately before and after a private offline render to obtain a delta.
/// `None` means that the graph contains a path whose observations are not fully
/// covered. A caller must not interpret it as zero. Query a quiescent graph or a
/// graph used only for private offline rendering; this snapshot is not atomic with
/// concurrent latency-plan updates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderAuditSnapshot {
    /// Compiled graph generation. Excluded from the latency plan hash.
    pub generation: u64,
    /// Project sample rate in hertz.
    pub sample_rate: u32,
    /// Active latency at the master output, or the maximum non-master output lag.
    pub endpoint_lag_frames: Option<u64>,
    /// BLAKE3 hash of the versioned deterministic latency-plan bytes.
    pub latency_plan_hash: String,
    /// Versioned deterministic JSON serialization of actual latency-plan provenance.
    pub latency_plan_bytes: Vec<u8>,
    /// Graph-boundary nonfinite observations before sanitization, when fully covered.
    /// This is `None` when a foreign processor or an opaque internal sanitizer
    /// (such as `float.preamp`) can hide observations inside its processing path.
    pub nonfinite_samples_before_sanitization: Option<u64>,
    /// Unique plug-in instances named by compile warnings that indicate missing functionality.
    pub missing_plugins: u64,
    /// Observed processing fallback blocks, including graph `StateLease` contention.
    /// `None` when foreign fallback routes are not covered.
    pub plugin_fallback_blocks: Option<u64>,
    /// Dropped events, when every event producer and receiver path is covered.
    pub dropped_events: Option<u64>,
}

impl RenderAuditSnapshot {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_graph(
        generation: u64,
        sample_rate: u32,
        endpoint_lag_frames: Option<u64>,
        latency_plan_hash: String,
        latency_plan_bytes: Vec<u8>,
        nonfinite_samples_before_sanitization: Option<u64>,
        missing_plugins: u64,
        plugin_fallback_blocks: Option<u64>,
        dropped_events: Option<u64>,
    ) -> Self {
        Self {
            generation,
            sample_rate,
            endpoint_lag_frames,
            latency_plan_hash,
            latency_plan_bytes,
            nonfinite_samples_before_sanitization,
            missing_plugins,
            plugin_fallback_blocks,
            dropped_events,
        }
    }
}
