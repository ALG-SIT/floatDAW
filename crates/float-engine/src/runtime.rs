//! v3.2 §2 SharedCell graph publication, deferred retirement, and RT processing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use basedrop::{Collector, Handle, Shared, SharedCell};
use thiserror::Error;

use crate::event::{RtEventReceiver, RtEventSender, event_queue};
use crate::transport::{TransportState, transport_pair};
use crate::{
    CallbackTimingProbe, CallbackTimingSummary, CompiledGraph, DeadlineWorkerPool,
    GainReductionSnapshot, InstanceMeterSnapshot, MasterMeterSnapshot, MasterSpectrumSnapshot,
    PluginHealthSnapshot, PluginParameterMap, RtCallback, TransportControl, TransportRenderContext,
    WorkerPoolConfig,
};
use float_core::{BeatTick, InstanceId, PluginBackendKind, Project, SampleTime, TrackId};

/// Runtime graph retirement and callback counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeMetrics {
    /// Number of graph replacements published.
    pub graph_swaps: u64,
    /// Number of old graphs reclaimed by the Service-owned Collector.
    pub graphs_retired: u64,
    /// Number of processed RT blocks.
    pub processed_blocks: u64,
    /// Service-aggregated callback deadline misses and proxy underruns.
    pub xrun_count: u64,
    /// Worst selected callback timing measurement in nanoseconds.
    pub callback_worst_ns: u64,
    /// Whether callback timing values measure processing duration or backend arrival spacing.
    #[serde(default)]
    pub callback_timing_kind: crate::CallbackTimingKind,
    /// Median selected callback timing measurement in nanoseconds.
    pub callback_median_ns: u64,
    /// 99th percentile selected callback timing measurement in nanoseconds.
    pub callback_p99_ns: u64,
}

/// Snapshot of graph activation and deferred callback state.
///
/// This reports callback selection, core DSP worker draining, and retained sandbox helper
/// draining. A helper timeout remains deferred until the helper actually completes; the
/// callback may then resume the frozen state. The barrier does not qualify native plug-in
/// state handoff and is not a transition-finished receipt. The control-thread snapshot is
/// not atomic with graph publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivationStatus {
    /// Generation currently published by the runtime graph cell.
    pub published_generation: u64,
    /// Generation selected by the callback, when a graph has been activated.
    pub callback_active_generation: Option<u64>,
    /// Render end watermark being drained while activation is deferred.
    pub quiescing_render_end: Option<u64>,
    /// Number of callbacks deferred while the previous core DSP state drains.
    pub deferred_callbacks: u64,
    /// Why callback activation remains deferred, when applicable.
    pub deferred_reason: Option<ActivationDeferredReason>,
    /// The retained foreign helper state no longer matches the frozen transport state.
    pub recreate_required: bool,
}

/// Callback-visible reason that a published generation has not been selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationDeferredReason {
    /// The prior generation still owns work or mutable DSP state.
    Busy,
    /// The helper completed after the retained transport state changed.
    RecreateRequired,
    /// A helper remained in flight past the configured deadline.
    HelperTimeout,
}

/// Error returned when shutdown ordering violates v3.2 §2 ownership.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RuntimeShutdownError {
    /// An RT processor or backend callback still owns the graph cell.
    #[error("RT processor must be dropped before Engine runtime shutdown")]
    RtStillAttached,
    /// basedrop retained handles or allocations after ordered retirement.
    #[error("basedrop collector retained handles or allocations at shutdown")]
    CollectorNotEmpty,
}

/// The Service cannot select a processor source matching the callback's actual graph.
///
/// Returned before any graph is compiled or published, so callers can refuse the edit
/// without changing project, history, or generation state.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("graph publication conflicts with the callback's actual active graph")]
pub(crate) struct GraphPublicationConflict;

const ADOPTION_FREE: u8 = 0;
const ADOPTION_CALLBACK: u8 = 1;
const ADOPTION_SERVICE: u8 = 2;

/// Callback side of the adoption exclusion. Held from before the published graph is
/// read until the actual active graph is recorded; every return releases it.
struct CallbackAdoption<'a>(&'a RtMetricsProbe);

impl<'a> CallbackAdoption<'a> {
    fn try_acquire(metrics: &'a RtMetricsProbe) -> Option<Self> {
        metrics
            .adoption_owner
            .compare_exchange(
                ADOPTION_FREE,
                ADOPTION_CALLBACK,
                Ordering::Acquire,
                Ordering::Relaxed,
            )
            .ok()
            .map(|_| Self(metrics))
    }
}

impl Drop for CallbackAdoption<'_> {
    fn drop(&mut self) {
        self.0
            .adoption_owner
            .store(ADOPTION_FREE, Ordering::Release);
    }
}

/// Where a reserved publication takes its built-in processors from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationSource {
    /// The published graph, described by the caller's committed project.
    Published,
    /// The retained graph the callback still renders, described by its own program.
    Retained,
}

/// Service-owned exclusion of callback adoption, held from processor-pool selection
/// through compilation to publication.
///
/// While held, the callback keeps rendering its actual graph but never adopts a
/// published one, so the source chosen here stays the graph the callback renders.
/// Dropping the reservation without publishing changes nothing.
pub(crate) struct GraphPublication {
    metrics: Arc<RtMetricsProbe>,
    source: PublicationSource,
    /// Committed project of the outgoing graph, kept only when that graph is the
    /// callback's actual graph and its processors cannot be written in place.
    outgoing_program: Option<Project>,
    /// Whether the callback may adopt this graph after the transport moved.
    /// Raw [`PlaybackRuntime::try_publish`] callers recreate the helpers instead.
    admits_transport_change: bool,
}

impl GraphPublication {
    /// Whether this publication adopts processors from the retained actual graph.
    #[cfg(test)]
    pub(crate) fn uses_retained_program_for_test(&self) -> bool {
        self.source == PublicationSource::Retained
    }
}

impl Drop for GraphPublication {
    fn drop(&mut self) {
        self.metrics
            .adoption_owner
            .store(ADOPTION_FREE, Ordering::Release);
    }
}

/// A displaced graph the callback still renders, kept until the callback moves on.
struct RetainedActive {
    graph: Shared<CompiledGraph>,
    /// Committed project the graph's processors held when it was displaced. `None`
    /// when the graph accepts in-place processor writes, so no snapshot describes it.
    program: Option<Project>,
}

struct RetirePlan {
    drop_audit: Arc<AtomicBool>,
}

impl RetirePlan {
    fn collection_complete(&self) -> bool {
        self.drop_audit.load(Ordering::Acquire)
    }

    fn finish(self) {
        assert!(
            self.collection_complete(),
            "retire completed before Collector reclaimed the graph"
        );
    }
}

/// Owns the basedrop Collector so that dropping the runtime reclaims its graphs.
///
/// A dropped `Collector` leaks everything still queued. For a graph with foreign
/// plug-ins that leaves every sandbox child running until this process exits.
struct GraphCollector(Option<Collector>);

impl Drop for GraphCollector {
    fn drop(&mut self) {
        // `None` after an ordered shutdown.
        let Some(mut collector) = self.0.take() else {
            return;
        };
        collector.collect();
        if collector.alloc_count() == 0 {
            let _ = collector.try_cleanup();
            return;
        }
        // The callback still renders a graph and must never destroy it itself, so
        // wait for it to detach on a thread of our own.
        let _ = std::thread::Builder::new()
            .name("float-graph-reaper".to_owned())
            .spawn(move || {
                while collector.alloc_count() != 0 {
                    std::thread::sleep(Duration::from_millis(20));
                    collector.collect();
                }
                let _ = collector.try_cleanup();
            });
    }
}

struct GraphRuntime {
    handle: Option<Handle>,
    current: Arc<SharedCell<CompiledGraph>>,
    retire_plans: Vec<RetirePlan>,
    graph_swaps: u64,
    graphs_retired: u64,
    /// Static parameter descriptors of the published graph. The map is built once per
    /// publication and shared by every snapshot instead of deep-cloning names and units.
    plugin_parameters_cache: std::sync::Mutex<Option<Arc<PluginParameterMap>>>,
    /// The one displaced graph the callback may still render. Never re-published and
    /// never read by the callback; released once the callback adopts a newer graph.
    retained: Option<RetainedActive>,
    /// Set by any in-place processor write after `retained` was displaced. Once set,
    /// the retained program no longer describes its processors until replaced.
    retained_program_invalidated: AtomicBool,
    /// Declared last: fields drop in order, and every graph above must already be
    /// queued when the Collector runs for the last time.
    collector: GraphCollector,
}

pub(crate) struct RtMetricsProbe {
    processed_blocks: AtomicU64,
    callback_active: AtomicBool,
    capture_callback_gate: AtomicU8,
    callback_timing: CallbackTimingProbe,
    worker_xrun_count: AtomicU64,
    sample_rate: AtomicU64,
    active_generation: AtomicU64,
    activated: AtomicBool,
    quiescing: AtomicBool,
    published_loop_change: AtomicBool,
    /// Copied from the publication under adoption ownership.
    admits_transport_change: AtomicBool,
    quiescing_render_end: AtomicU64,
    deferred_callbacks: AtomicU64,
    deferred_reason: AtomicU64,
    activation_timeout_ns: AtomicU64,
    /// Adoption ownership: free, callback, or Service publication. Not a metric.
    adoption_owner: AtomicU8,
    /// Address of the graph the callback actually renders; 0 before the first
    /// adoption and after the processor detaches. Written only under adoption ownership.
    actual_graph: AtomicUsize,
    /// Generation of `actual_graph`, written with it.
    actual_generation: AtomicU64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FrozenTransportIdentity {
    position: u64,
    seek_epoch: u64,
    stop_epoch: u64,
    playing: bool,
    loop_start: u64,
    loop_end: u64,
    loop_enabled: bool,
    recording: bool,
}

impl FrozenTransportIdentity {
    fn from_transport(transport: &TransportState) -> Self {
        Self {
            position: transport.position(),
            seek_epoch: transport.seek_epoch(),
            stop_epoch: transport.stop_epoch(),
            playing: transport.playing(),
            loop_start: transport.loop_start(),
            loop_end: transport.loop_end(),
            loop_enabled: transport.loop_enabled() && !transport.linear_audio(),
            recording: transport.recording(),
        }
    }
}

// Bit 0 belongs to the sole callback; bit 1 excludes new callbacks for the
// nonRT capture transaction. A CAS, not an is_active sample,
// closes the admission race. No callback waits or takes a lock.
pub(crate) struct PluginControlCaptureGuard(Arc<RtMetricsProbe>);

/// Longest wait of a project edit for its shared helpers.
const EDIT_ACTIVATION_WAIT: Duration = Duration::from_millis(100);

/// Longest wait of a publication that can simply be repeated later. Callbacks are
/// silent while it lasts, so a helper that needs longer defers the publication.
pub(crate) const RETRYABLE_ACTIVATION_WAIT: Duration = Duration::from_millis(5);

impl PluginControlCaptureGuard {
    pub(crate) fn begin(metrics: &Arc<RtMetricsProbe>) -> Option<Self> {
        Self::begin_within(metrics, EDIT_ACTIVATION_WAIT)
    }

    fn begin_within(metrics: &Arc<RtMetricsProbe>, wait: Duration) -> Option<Self> {
        let previous = metrics.capture_callback_gate.fetch_or(2, Ordering::AcqRel);
        if previous & 2 != 0 {
            return None;
        }
        let guard = Self(Arc::clone(metrics));
        let deadline = Instant::now() + wait;
        while metrics.capture_callback_gate.load(Ordering::Acquire) & 1 != 0 {
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::yield_now();
        }
        Some(guard)
    }
}

impl Drop for PluginControlCaptureGuard {
    fn drop(&mut self) {
        self.0
            .capture_callback_gate
            .fetch_and(!2, Ordering::Release);
    }
}

impl RtMetricsProbe {
    pub(crate) fn new(sample_rate: u32) -> Self {
        Self {
            processed_blocks: AtomicU64::new(0),
            callback_active: AtomicBool::new(false),
            capture_callback_gate: AtomicU8::new(0),
            callback_timing: CallbackTimingProbe::new(),
            worker_xrun_count: AtomicU64::new(0),
            sample_rate: AtomicU64::new(u64::from(sample_rate)),
            active_generation: AtomicU64::new(0),
            activated: AtomicBool::new(false),
            quiescing: AtomicBool::new(false),
            published_loop_change: AtomicBool::new(false),
            admits_transport_change: AtomicBool::new(false),
            quiescing_render_end: AtomicU64::new(0),
            deferred_callbacks: AtomicU64::new(0),
            deferred_reason: AtomicU64::new(0),
            activation_timeout_ns: AtomicU64::new(2_000_000_000),
            adoption_owner: AtomicU8::new(ADOPTION_FREE),
            actual_graph: AtomicUsize::new(0),
            actual_generation: AtomicU64::new(0),
        }
    }

    /// Identity of the callback's actual graph, or `None` before adoption or after detach.
    ///
    /// The address is compared only with graphs the caller keeps alive, so a reused
    /// allocation can never match a different live graph.
    fn actual_graph(&self) -> Option<(usize, u64)> {
        let address = self.actual_graph.load(Ordering::Acquire);
        (address != 0).then(|| (address, self.actual_generation.load(Ordering::Acquire)))
    }

    fn summary(&self) -> (u64, CallbackTimingSummary, u64) {
        (
            self.processed_blocks.load(Ordering::Acquire),
            self.callback_timing.summary(),
            self.worker_xrun_count.load(Ordering::Acquire),
        )
    }
}

impl GraphRuntime {
    fn new(initial: CompiledGraph) -> Self {
        let collector = Collector::new();
        let handle = collector.handle();
        let initial = Shared::new(&handle, initial);
        Self {
            handle: Some(handle),
            current: Arc::new(SharedCell::new(initial)),
            retire_plans: Vec::new(),
            graph_swaps: 0,
            graphs_retired: 0,
            plugin_parameters_cache: std::sync::Mutex::new(None),
            retained: None,
            retained_program_invalidated: AtomicBool::new(false),
            collector: GraphCollector(Some(collector)),
        }
    }

    fn graph_address(graph: &CompiledGraph) -> usize {
        std::ptr::from_ref(graph) as usize
    }

    fn retained_matches(&self, address: usize) -> bool {
        self.retained
            .as_ref()
            .is_some_and(|retained| Self::graph_address(&retained.graph) == address)
    }

    /// Releases the retained graph once the callback no longer renders it.
    ///
    /// The callback only ever adopts the published graph, and the retained graph is
    /// never published again, so a mismatch observed once is permanent. No adoption
    /// ownership is needed to make this decision.
    fn release_retained_if_detached(&mut self, actual: Option<(usize, u64)>) {
        if self.retained.is_some()
            && !actual.is_some_and(|(address, _)| self.retained_matches(address))
        {
            self.retained = None;
        }
    }

    fn invalidate_retained_program(&self) {
        self.retained_program_invalidated
            .store(true, Ordering::Release);
    }

    fn publish(&mut self, graph: CompiledGraph) {
        let handle = self.handle.as_ref().expect("runtime handle must exist");
        let graph = Shared::new(handle, graph);
        let retired = self.current.replace(graph);
        *self
            .plugin_parameters_cache
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let plan = RetirePlan {
            drop_audit: retired.drop_audit(),
        };
        drop(retired);
        self.retire_plans.push(plan);
        self.graph_swaps = self.graph_swaps.saturating_add(1);
        self.collect();
    }

    fn update_parameters(&self, project: &float_core::Project) -> bool {
        // Published processors may be shared with the retained graph.
        self.invalidate_retained_program();
        self.current.get().update_parameters(project)
    }

    fn can_update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.current.get().can_update_mix_parameters(project)
    }

    fn update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.current.get().update_mix_parameters(project)
    }

    fn update_effect_parameters(&self, updates: &[(InstanceId, String, f64)]) -> bool {
        if !updates.is_empty() {
            self.invalidate_retained_program();
        }
        self.current.get().update_effect_parameters(updates)
    }

    fn set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        if !updates.is_empty() {
            self.invalidate_retained_program();
        }
        self.current.get().set_effect_enabled(updates)
    }

    fn collect(&mut self) {
        self.collector
            .0
            .as_mut()
            .expect("runtime collector must exist")
            .collect();
        let mut index = 0;
        while index < self.retire_plans.len() {
            if self.retire_plans[index].collection_complete() {
                let plan = self.retire_plans.swap_remove(index);
                plan.finish();
                self.graphs_retired = self.graphs_retired.saturating_add(1);
            } else {
                index += 1;
            }
        }
    }

    fn plugin_health(&self) -> Vec<PluginHealthSnapshot> {
        let graph = self.current.get();
        graph.plugin_health()
    }

    fn plugin_parameters(&self) -> Arc<PluginParameterMap> {
        let mut cache = self
            .plugin_parameters_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let graph = self.current.get();
        if cache.is_none() {
            *cache = Some(Arc::new(graph.plugin_parameters()));
        }
        Arc::clone(cache.as_ref().expect("parameter cache initialized"))
    }

    fn take_track_meters(&self) -> Vec<(TrackId, f32, f32)> {
        self.current.get().take_track_meters()
    }

    fn master_meter(&self) -> MasterMeterSnapshot {
        self.current.get().master_meter()
    }

    fn master_spectrum(&self) -> MasterSpectrumSnapshot {
        self.current.get().master_spectrum()
    }

    fn take_gain_reduction_meters(&self) -> Vec<GainReductionSnapshot> {
        self.current.get().take_gain_reduction_meters()
    }

    fn instance_meters(&self, instance: InstanceId) -> Option<InstanceMeterSnapshot> {
        self.current.get().instance_meters(instance)
    }

    fn preview_effect_parameter(&self, instance: InstanceId, parameter: &str, value: f64) -> bool {
        self.invalidate_retained_program();
        self.current
            .get()
            .preview_effect_parameter(instance, parameter, value)
    }

    fn automation_parameter_is_latency_safe(&self, instance: InstanceId, parameter: &str) -> bool {
        self.current
            .get()
            .automation_parameter_is_latency_safe(instance, parameter)
    }

    fn can_trigger_instrument_note(&self, instance: InstanceId) -> bool {
        self.current.get().can_trigger_instrument_note(instance)
    }

    fn request_instance_live_midi_reset(&self, instance: InstanceId) -> bool {
        self.current
            .get()
            .request_instance_live_midi_reset(instance)
    }

    fn kill_sandbox_child_for_test(&self, instance_id: InstanceId) -> bool {
        let graph = self.current.get();
        graph.kill_sandbox_child_for_test(instance_id)
    }

    fn shutdown(self) -> Result<(u64, u64), RuntimeShutdownError> {
        if Arc::strong_count(&self.current) != 1 {
            return Err(RuntimeShutdownError::RtStillAttached);
        }
        let GraphRuntime {
            mut collector,
            mut handle,
            current,
            mut retire_plans,
            graph_swaps,
            mut graphs_retired,
            plugin_parameters_cache: _,
            retained,
            retained_program_invalidated: _,
        } = self;
        let cell = Arc::try_unwrap(current).map_err(|_| RuntimeShutdownError::RtStillAttached)?;
        // The callback has detached, so the retained graph has no renderer left. Release
        // it before draining so its pending retire plan can complete.
        drop(retained);
        let final_graph = cell.into_inner();
        let final_plan = RetirePlan {
            drop_audit: final_graph.drop_audit(),
        };
        drop(final_graph);
        retire_plans.push(final_plan);

        let collector_ref = collector.0.as_mut().expect("runtime collector must exist");
        while !retire_plans.is_empty() {
            collector_ref.collect();
            let mut index = 0;
            while index < retire_plans.len() {
                if retire_plans[index].collection_complete() {
                    retire_plans.swap_remove(index).finish();
                    graphs_retired = graphs_retired.saturating_add(1);
                } else {
                    index += 1;
                }
            }
            std::thread::yield_now();
        }
        drop(handle.take());
        let mut collector = collector.0.take().expect("runtime collector must exist");
        collector.collect();
        if collector.alloc_count() != 0 || collector.try_cleanup().is_err() {
            return Err(RuntimeShutdownError::CollectorNotEmpty);
        }
        Ok((graph_swaps, graphs_retired))
    }
}

#[cfg(test)]
pub(crate) enum ResetWaitCheckpoint {
    Entered,
    Pending,
}

/// Service-owned Phase 0 runtime connecting graph publication, transport, and events.
pub struct PlaybackRuntime {
    graph: GraphRuntime,
    transport: TransportControl,
    rt_transport: Arc<TransportState>,
    event_sender: RtEventSender,
    #[cfg(test)]
    pub(crate) reset_wait_probe: Option<Box<dyn Fn(ResetWaitCheckpoint) + Send + Sync>>,
    event_receiver: Option<RtEventReceiver>,
    output_tap: crate::OutputTap,
    output_tap_sink: Option<crate::OutputTapSink>,
    rt_metrics: Arc<RtMetricsProbe>,
    worker_pool_construction: WorkerPoolConstruction,
    worker_scheduling_diagnostics: Option<crate::SchedulingDiagnostics>,
}

/// Result of constructing the explicitly requested deadline worker pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerPoolConstruction {
    /// The serial runtime path was selected.
    NotRequested,
    /// The requested worker pool and all worker threads were created.
    Accepted,
    /// Pool allocation or worker/reaper startup was rejected.
    Rejected,
}

impl PlaybackRuntime {
    /// Creates a runtime around one already compiled initial graph.
    pub fn new(initial: CompiledGraph, event_capacity: usize) -> Self {
        let (transport, rt_transport) = transport_pair();
        let loop_region = initial.loop_region;
        let sample_rate = initial.sample_rate;
        transport.set_loop(
            loop_region.enabled(),
            loop_region.start(),
            loop_region.end(),
        );
        let (event_sender, event_receiver) = event_queue(event_capacity);
        let (output_tap_sink, output_tap) =
            crate::output_tap_pair(crate::DEFAULT_OUTPUT_TAP_CAPACITY_FRAMES);
        Self {
            graph: GraphRuntime::new(initial),
            transport,
            rt_transport,
            event_sender,
            #[cfg(test)]
            reset_wait_probe: None,
            event_receiver: Some(event_receiver),
            output_tap,
            output_tap_sink: Some(output_tap_sink),
            rt_metrics: Arc::new(RtMetricsProbe::new(sample_rate)),
            worker_pool_construction: WorkerPoolConstruction::NotRequested,
            worker_scheduling_diagnostics: None,
        }
    }

    pub(crate) fn restrict_parameter_events(&mut self) {
        self.event_sender.restrict_parameter_events();
    }

    /// Sets the helper drain deadline before transferring the callback processor.
    pub fn set_activation_helper_timeout(&self, timeout: Duration) {
        self.rt_metrics.activation_timeout_ns.store(
            u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Release,
        );
    }

    /// Returns the non-RT handle of the master output tap used for capture and verification.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.output_tap.clone()
    }

    /// Reads the currently published and callback activation generations.
    ///
    /// Includes retained sandbox helper draining. Timeout keeps activation deferred until
    /// actual helper completion, after which the callback may resume the frozen state.
    /// This does not qualify native plug-in handoff or provide a transition-finished receipt.
    pub fn activation_status(&self) -> ActivationStatus {
        let published_generation = self.graph.current.get().generation();
        let callback_active_generation = self
            .rt_metrics
            .activated
            .load(Ordering::Acquire)
            .then(|| self.rt_metrics.active_generation.load(Ordering::Acquire));
        let quiescing_render_end = self
            .rt_metrics
            .quiescing
            .load(Ordering::Acquire)
            .then(|| self.rt_metrics.quiescing_render_end.load(Ordering::Acquire));
        ActivationStatus {
            published_generation,
            callback_active_generation,
            quiescing_render_end,
            deferred_callbacks: self.rt_metrics.deferred_callbacks.load(Ordering::Acquire),
            deferred_reason: match self.rt_metrics.deferred_reason.load(Ordering::Acquire) {
                1 => Some(ActivationDeferredReason::Busy),
                2 => Some(ActivationDeferredReason::RecreateRequired),
                3 => Some(ActivationDeferredReason::HelperTimeout),
                _ => None,
            },
            recreate_required: self.rt_metrics.deferred_reason.load(Ordering::Acquire) == 2,
        }
    }

    /// Returns runtime-only transport control for UI/Service observation.
    pub fn transport(&self) -> TransportControl {
        self.transport.clone()
    }

    /// Returns the single Service-side SetParam producer.
    pub fn event_sender(&mut self) -> &mut RtEventSender {
        &mut self.event_sender
    }

    /// Requests an RT-side clear of held live-MIDI state on the current graph.
    pub fn request_live_midi_reset(&self, track: float_core::TrackId) -> bool {
        self.graph.current.get().request_live_midi_reset(track)
    }

    /// Moves the single RT processor into an audio backend callback.
    pub fn take_rt_processor(&mut self) -> Option<RtProcessor> {
        let graph = self.graph.current.get();
        if graph.is_music_parallel_profile()
            && graph.can_render_static_tracks_parallel()
            && graph.parallel_track_count() > AUTOMATIC_SERIAL_TRACK_THRESHOLD
        {
            drop(graph);
            return self.take_rt_processor_with_automatic_worker_pool(automatic_worker_count());
        }
        let output_tap = self.output_tap_sink.take();
        self.event_receiver.take().map(|events| RtProcessor {
            current: Arc::clone(&self.graph.current),
            active_graph: None,
            activation_baseline_graph: Some(self.graph.current.get()),
            transport: Arc::clone(&self.rt_transport),
            events,
            output_tap,
            render_frame_cursor: 0,
            processed_blocks: 0,
            rt_metrics: Arc::clone(&self.rt_metrics),
            worker_pool: None,
            automatic_worker_budget: false,
            active_clicks: [
                ActiveClick::default(),
                ActiveClick::default(),
                ActiveClick::default(),
                ActiveClick::default(),
            ],
            loop_ramp_in_remaining: 0,
            transition: OutputTransition::default(),
            active_parameter_revision: 0,
            active_seek_epoch: 0,
            cleared_seek_epoch: 0,
            last_loop_region: (false, 0, 0),
            last_callback_position: 0,
            active_stop_epoch: 0,
            pending_timeline_stop_release: false,
            transport_epoch: 0,
            timeline_epoch: 0,
            activation_transport_snapshot: None,
            last_rendered_transport_snapshot: Some(FrozenTransportIdentity::from_transport(
                &self.rt_transport,
            )),
            quiesce_started_at: None,
            post_render_seek_for_test: None,
            pdc_history_copy: crate::graph::PdcHistoryCopy::NotAttempted,
        })
    }

    /// Takes the processor with the automatic Music pool profile and `workers` threads.
    ///
    /// The callback budget follows the live callback; workers request the platform's
    /// real-time scheduling class. Exposed for same-profile measurements.
    pub(crate) fn take_rt_processor_with_automatic_worker_pool(
        &mut self,
        workers: usize,
    ) -> Option<RtProcessor> {
        self.take_rt_processor_with_live_budget_pool(automatic_worker_pool_config(workers))
    }

    /// Takes the processor with `config` and a callback budget that follows the live
    /// callback, as the automatic profile does.
    pub(crate) fn take_rt_processor_with_live_budget_pool(
        &mut self,
        config: WorkerPoolConfig,
    ) -> Option<RtProcessor> {
        let mut processor = self.take_rt_processor_with_worker_pool(config)?;
        processor.automatic_worker_budget = true;
        Some(processor)
    }

    /// Moves the single RT processor into an audio backend callback with an opt-in worker pool.
    pub fn take_rt_processor_with_worker_pool(
        &mut self,
        config: WorkerPoolConfig,
    ) -> Option<RtProcessor> {
        let output_tap = self.output_tap_sink.take();
        self.event_receiver.take().map(|events| {
            let current = Arc::clone(&self.graph.current);
            let worker_pool = DeadlineWorkerPool::new(Arc::clone(&current), config);
            self.worker_pool_construction = if let Some(pool) = &worker_pool {
                self.worker_scheduling_diagnostics = Some(pool.scheduling_diagnostics());
                WorkerPoolConstruction::Accepted
            } else {
                WorkerPoolConstruction::Rejected
            };
            RtProcessor {
                current,
                active_graph: None,
                activation_baseline_graph: Some(self.graph.current.get()),
                transport: Arc::clone(&self.rt_transport),
                events,
                output_tap,
                render_frame_cursor: 0,
                processed_blocks: 0,
                rt_metrics: Arc::clone(&self.rt_metrics),
                worker_pool,
                automatic_worker_budget: false,
                active_clicks: [
                    ActiveClick::default(),
                    ActiveClick::default(),
                    ActiveClick::default(),
                    ActiveClick::default(),
                ],
                loop_ramp_in_remaining: 0,
                transition: OutputTransition::default(),
                active_parameter_revision: 0,
                active_seek_epoch: 0,
                cleared_seek_epoch: 0,
                last_loop_region: (false, 0, 0),
                last_callback_position: 0,
                active_stop_epoch: 0,
                pending_timeline_stop_release: false,
                transport_epoch: 0,
                timeline_epoch: 0,
                activation_transport_snapshot: None,
                last_rendered_transport_snapshot: Some(FrozenTransportIdentity::from_transport(
                    &self.rt_transport,
                )),
                quiesce_started_at: None,
                post_render_seek_for_test: None,
                pdc_history_copy: crate::graph::PdcHistoryCopy::NotAttempted,
            }
        })
    }

    /// Returns the actual read-only worker reports retained for this runtime.
    pub fn worker_scheduling_diagnostics(&self) -> Option<crate::SchedulingDiagnostics> {
        self.worker_scheduling_diagnostics.clone()
    }

    /// Reports whether the explicit worker-pool request was accepted or rejected.
    pub fn worker_pool_construction(&self) -> WorkerPoolConstruction {
        self.worker_pool_construction
    }

    #[cfg(test)]
    pub(crate) fn published_graph_for_test(&self) -> Shared<CompiledGraph> {
        self.graph.current.get()
    }

    /// Publishes a Service-compiled graph and attempts deferred reclamation.
    ///
    /// Candidates must have a coherent PDC plan. Service callers validate this
    /// before committing the matching CommandBus draft.
    pub fn publish(&mut self, graph: CompiledGraph) {
        self.try_publish(graph)
            .expect("only a PDC-coherent graph can be published");
    }

    /// Rejects an incoherent PDC candidate without replacing the active graph.
    ///
    /// Callers without a committed project description take an adoption reservation
    /// here. The displaced graph is retained by identity only, so later publications
    /// fall back to the published processor pool.
    pub fn try_publish(&mut self, graph: CompiledGraph) -> Result<(), crate::GraphCompileError> {
        let publication = GraphPublication {
            metrics: self.acquire_publication(),
            source: PublicationSource::Published,
            outgoing_program: None,
            admits_transport_change: false,
        };
        self.try_publish_reserved(publication, graph)
    }

    /// Spins until the Service owns callback adoption. The callback holds it only
    /// across one adoption decision and never waits, so the wait is bounded.
    fn acquire_publication(&self) -> Arc<RtMetricsProbe> {
        loop {
            match self.rt_metrics.adoption_owner.compare_exchange(
                ADOPTION_FREE,
                ADOPTION_SERVICE,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Arc::clone(&self.rt_metrics),
                Err(ADOPTION_SERVICE) => {
                    panic!("a Service graph publication is already reserved");
                }
                Err(_) => std::thread::yield_now(),
            }
        }
    }

    /// Reserves callback adoption and selects the processor source for one publication.
    ///
    /// `outgoing_project` is the committed project the published graph renders, the
    /// same project a caller passes to [`Self::publication_pool`]. While the returned
    /// reservation lives, the callback renders its actual graph but adopts nothing.
    /// Fails before any compile when this Service already holds a reservation or when
    /// the callback's actual graph is neither the published nor the retained graph.
    pub(crate) fn begin_publication(
        &self,
        outgoing_project: &Project,
    ) -> Result<GraphPublication, GraphPublicationConflict> {
        loop {
            match self.rt_metrics.adoption_owner.compare_exchange(
                ADOPTION_FREE,
                ADOPTION_SERVICE,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                // The Service is serialized; a second reservation would wait on itself.
                Err(ADOPTION_SERVICE) => return Err(GraphPublicationConflict),
                Err(_) => std::thread::yield_now(),
            }
        }
        let mut publication = GraphPublication {
            metrics: Arc::clone(&self.rt_metrics),
            source: PublicationSource::Published,
            outgoing_program: None,
            admits_transport_change: true,
        };
        let outgoing = self.graph.current.get();
        match self.rt_metrics.actual_graph() {
            None => {}
            Some((address, _)) if address == GraphRuntime::graph_address(&outgoing) => {
                if outgoing.describes_processors_by_program() {
                    publication.outgoing_program = Some(outgoing_project.clone());
                }
            }
            Some((address, _)) if self.graph.retained_matches(address) => {
                let retained = self
                    .graph
                    .retained
                    .as_ref()
                    .expect("retained graph matched");
                if retained.program.is_some()
                    && retained.graph.describes_processors_by_program()
                    && outgoing.describes_processors_by_program()
                    && !self
                        .graph
                        .retained_program_invalidated
                        .load(Ordering::Acquire)
                {
                    publication.source = PublicationSource::Retained;
                }
            }
            // Dropping the reservation releases adoption without side effects.
            Some(_) => return Err(GraphPublicationConflict),
        }
        Ok(publication)
    }

    /// Returns the processor pool for a reserved publication.
    ///
    /// Built-in processors, clip readers, and the state lease come from the graph the
    /// callback actually renders. A retained graph is described by its own displaced
    /// program, never by `live_project`, which describes only the published graph and
    /// still supplies its reusable foreign processors.
    pub(crate) fn publication_pool(
        &self,
        publication: &GraphPublication,
        live_project: &Project,
    ) -> crate::graph::BuiltinProcessorPool {
        assert!(Arc::ptr_eq(&publication.metrics, &self.rt_metrics));
        let published = self
            .graph
            .current
            .get()
            .builtin_processor_pool(live_project);
        if publication.source == PublicationSource::Published
            || self
                .graph
                .retained_program_invalidated
                .load(Ordering::Acquire)
        {
            return published;
        }
        let retained = self
            .graph
            .retained
            .as_ref()
            .expect("a retained source stays retained while reserved");
        let program = retained
            .program
            .as_ref()
            .expect("a retained source has a program");
        retained
            .graph
            .builtin_processor_pool(program)
            .with_foreign_from(published)
    }

    /// Freezes callbacks and validates shared helper ownership before a graph
    /// replacement is committed. Failed admission reopens the old graph;
    /// successful admission stays frozen until the reserved publication is made.
    pub(crate) fn prepare_graph_activation(
        &self,
        candidate: &CompiledGraph,
        existing_guard: Option<&PluginControlCaptureGuard>,
    ) -> Result<Option<PluginControlCaptureGuard>, ActivationDeferredReason> {
        self.prepare_graph_activation_within(candidate, existing_guard, EDIT_ACTIVATION_WAIT)
    }

    /// Let a shared VST3 child finish a transport reset while the old graph
    /// still renders. This is only a hint: activation must recheck the actual
    /// source and all receipts under callback exclusion even after a timeout.
    pub(crate) fn await_reinstantiate_reset(&self, candidate: &CompiledGraph) {
        #[cfg(test)]
        if let Some(probe) = &self.reset_wait_probe {
            probe(ResetWaitCheckpoint::Entered);
        }
        if self.event_receiver.is_some() || self.transport.plugin_state_capture_active() {
            return;
        }
        let source = self.graph_activation_source();
        let deadline = Instant::now() + EDIT_ACTIVATION_WAIT;
        while source.shared_reset_pending(candidate) && Instant::now() < deadline {
            #[cfg(test)]
            if let Some(probe) = &self.reset_wait_probe {
                probe(ResetWaitCheckpoint::Pending);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// [`Self::prepare_graph_activation`] with a caller-selected wait.
    pub(crate) fn prepare_graph_activation_within(
        &self,
        candidate: &CompiledGraph,
        existing_guard: Option<&PluginControlCaptureGuard>,
        wait: Duration,
    ) -> Result<Option<PluginControlCaptureGuard>, ActivationDeferredReason> {
        // No callback has been constructed, so no old audio publisher can race
        // adoption. Closing helpers here would also reject post-commit controls
        // until a callback that does not exist reopens them.
        // An asynchronous stopped capture already owns callback exclusion. Keep
        // its existing edit/touched-instance protocol rather than nesting a freeze.
        if self.event_receiver.is_some()
            || (existing_guard.is_none() && self.transport.plugin_state_capture_active())
        {
            return Ok(None);
        }
        let source = self.graph_activation_source();
        if !source.has_shared_sandbox_instances(candidate) {
            return Ok(None);
        }
        // A staged CLAP state capture already owns the same callback freeze.
        // Keep that caller-owned guard instead of attempting a nested capture.
        let guard = if existing_guard.is_some() {
            None
        } else {
            Some(
                PluginControlCaptureGuard::begin_within(&self.rt_metrics, wait)
                    .ok_or(ActivationDeferredReason::Busy)?,
            )
        };
        let deadline = Instant::now() + wait;
        while !source.state_is_quiescent() {
            if Instant::now() >= deadline {
                return Err(ActivationDeferredReason::Busy);
            }
            std::thread::yield_now();
        }
        source.begin_sandbox_activation_quiesce(candidate);
        loop {
            let recreate_required = source.sandbox_activation_recreate_required(candidate);
            if recreate_required || Instant::now() >= deadline {
                // No candidate was published. Restore submission to the actual
                // old graph rather than leaving its helper behind a closed gate.
                source.resume_sandbox_activation_quiesce(candidate);
                return Err(if recreate_required {
                    ActivationDeferredReason::RecreateRequired
                } else {
                    ActivationDeferredReason::Busy
                });
            }
            if source.sandbox_activation_quiescent(candidate) {
                return Ok(guard);
            }
            std::thread::yield_now();
        }
    }

    fn graph_activation_source(&self) -> Shared<CompiledGraph> {
        let published = self.graph.current.get();
        self.rt_metrics
            .actual_graph()
            .and_then(|(address, _)| {
                self.graph
                    .retained
                    .as_ref()
                    .filter(|retained| GraphRuntime::graph_address(&retained.graph) == address)
                    .map(|retained| Shared::clone(&retained.graph))
            })
            .unwrap_or(published)
    }

    pub(crate) fn keeps_shared_streams(&self, candidate: &CompiledGraph) -> bool {
        self.graph_activation_source()
            .keeps_shared_streams(candidate)
    }

    /// Reopens retained sandbox helpers if a late edit check cancels publication.
    pub(crate) fn abort_graph_activation(&self, candidate: &CompiledGraph) {
        self.graph_activation_source()
            .resume_sandbox_activation_quiesce(candidate);
    }

    // The old publication may still own a CLAP receipt consumed before the
    // storage error. Its adoption, not the failed edit, must reopen that gate.
    pub(crate) fn abort_retirement_activation(&self, candidate: &CompiledGraph) {
        let status = self.activation_status();
        let pending = status
            .callback_active_generation
            .filter(|g| *g != status.published_generation)
            .map(|_| self.graph.current.get());
        self.graph_activation_source()
            .resume_except_pending_clap(candidate, pending.as_deref());
    }

    /// Publishes a graph compiled under `publication`, consuming the reservation.
    ///
    /// Expects a PDC-coherent graph, as [`Self::publish`] does.
    pub(crate) fn publish_reserved(&mut self, publication: GraphPublication, graph: CompiledGraph) {
        assert!(Arc::ptr_eq(&publication.metrics, &self.rt_metrics));
        self.try_publish_reserved(publication, graph)
            .expect("only a PDC-coherent graph can be published");
    }

    fn try_publish_reserved(
        &mut self,
        mut publication: GraphPublication,
        mut graph: CompiledGraph,
    ) -> Result<(), crate::GraphCompileError> {
        if let Some(error) = graph.last_pdc_failure() {
            return Err(error);
        }
        graph.validate_publication_contract()?;
        let outgoing = self.graph.current.get();
        // Adoption is owned by this publication, so the callback's actual graph cannot
        // change until the reservation drops after the swap below.
        match self.rt_metrics.actual_graph() {
            Some((address, _)) if address == GraphRuntime::graph_address(&outgoing) => {
                self.graph.retained = Some(RetainedActive {
                    graph: Shared::clone(&outgoing),
                    program: publication.outgoing_program.take(),
                });
                self.graph
                    .retained_program_invalidated
                    .store(false, Ordering::Release);
            }
            Some((address, _)) if self.graph.retained_matches(address) => {}
            // Never adopted, detached, or (unreachable) unknown: nothing to retain.
            _ => self.graph.retained = None,
        }
        graph.inherit_master_meter(&outgoing);
        drop(outgoing);
        let loop_region = graph.loop_region;
        if self.transport.loop_enabled() != loop_region.enabled()
            || self.transport.loop_start() != loop_region.start()
            || self.transport.loop_end() != loop_region.end()
        {
            self.rt_metrics
                .published_loop_change
                .store(true, Ordering::Release);
        }
        self.rt_metrics
            .admits_transport_change
            .store(publication.admits_transport_change, Ordering::Release);
        self.rt_metrics
            .sample_rate
            .store(u64::from(graph.sample_rate), Ordering::Release);
        self.transport.set_loop(
            loop_region.enabled(),
            loop_region.start(),
            loop_region.end(),
        );
        self.graph.publish(graph);
        Ok(())
    }

    /// Updates graph-shape-invariant parameters without replacing the active graph.
    pub fn update_parameters(&self, project: &float_core::Project) -> bool {
        self.graph.update_parameters(project)
    }

    pub(crate) fn can_update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.graph.can_update_mix_parameters(project)
    }

    pub(crate) fn update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.graph.update_mix_parameters(project)
    }

    #[cfg(test)]
    pub(crate) fn track_mix_gain_for_test(&self, track_id: float_core::TrackId) -> Option<f64> {
        self.graph.current.get().track_mix_gain_for_test(track_id)
    }

    pub(crate) fn queued_parameter_target(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> Option<crate::event::RtPluginParameter> {
        self.graph
            .current
            .get()
            .queued_parameter_target(instance, parameter)
    }

    pub(crate) fn can_set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        self.graph.current.get().can_set_effect_enabled(updates)
    }

    /// Updates only parameters explicitly named by one committed effect edit batch.
    pub fn update_effect_parameters(&self, updates: &[(InstanceId, String, f64)]) -> bool {
        self.graph.update_effect_parameters(updates)
    }

    /// Returns the live graph's built-in processors so the next compile can adopt them.
    ///
    /// `live_project` is the committed project the live graph was compiled from.
    pub fn builtin_processor_pool(
        &self,
        live_project: &Project,
    ) -> crate::graph::BuiltinProcessorPool {
        self.graph
            .current
            .get()
            .builtin_processor_pool(live_project)
    }

    /// Toggles effect bypass in the live graph without a rebuild or a graph swap.
    ///
    /// Returns false when the live graph cannot bypass one of the targets, so the
    /// caller must recompile instead.
    pub fn set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        self.graph.set_effect_enabled(updates)
    }

    /// Updates one live track target without publishing a graph.
    pub fn preview_track_param(
        &self,
        track: float_core::TrackId,
        value: &float_core::TrackParam,
    ) -> bool {
        if let float_core::TrackParam::Volume(volume) = value
            && !float_core::is_track_gain_db_valid(volume.get())
        {
            return false;
        }
        self.graph.current.get().preview_track_param(track, value)
    }

    pub(crate) fn restore_track_param(
        &self,
        track: float_core::TrackId,
        value: &float_core::TrackParam,
    ) -> bool {
        if let float_core::TrackParam::Volume(volume) = value
            && !volume.get().is_finite()
        {
            return false;
        }
        self.graph.current.get().preview_track_param(track, value)
    }

    /// Runs the Service-owned basedrop Collector and completes ready retire plans.
    pub fn collect_retired(&mut self) {
        let actual = self.rt_metrics.actual_graph();
        self.graph.release_retained_if_detached(actual);
        self.graph.collect();
    }

    /// Generation of the retained displaced graph, if the callback may still render it.
    #[cfg(test)]
    pub(crate) fn retained_generation_for_test(&self) -> Option<u64> {
        self.graph
            .retained
            .as_ref()
            .map(|retained| retained.graph.generation())
    }

    /// Returns Service-side graph counters and an atomic snapshot of RT callback metrics.
    pub fn metrics(&self) -> RuntimeMetrics {
        let (processed_blocks, callback_timing, worker_xrun_count) = self.rt_metrics.summary();
        RuntimeMetrics {
            graph_swaps: self.graph.graph_swaps,
            graphs_retired: self.graph.graphs_retired,
            processed_blocks,
            xrun_count: callback_timing.xrun_count.saturating_add(worker_xrun_count),
            callback_worst_ns: callback_timing.max_ns,
            callback_timing_kind: callback_timing.kind,
            callback_median_ns: callback_timing.median_ns,
            callback_p99_ns: callback_timing.p99_ns,
        }
    }

    pub(crate) fn callback_timing(&self) -> CallbackTimingSummary {
        self.rt_metrics.callback_timing.summary()
    }

    pub(crate) fn worker_xrun_count(&self) -> u64 {
        self.rt_metrics.worker_xrun_count.load(Ordering::Acquire)
    }

    /// Generation of the graph currently published by the control thread.
    pub fn graph_generation(&self) -> u64 {
        self.graph.current.get().generation()
    }

    pub(crate) fn pdc_failure(&self) -> Option<crate::GraphCompileError> {
        self.graph.current.get().last_pdc_failure()
    }

    #[cfg(test)]
    pub(crate) fn inject_reported_latency_for_test(
        &self,
        instance: InstanceId,
        frames: u32,
    ) -> bool {
        self.graph
            .current
            .get()
            .inject_reported_latency_for_test(instance, frames)
    }

    /// Returns current plug-in health from the published graph.
    pub fn plugin_health(&self) -> Vec<PluginHealthSnapshot> {
        self.graph.plugin_health()
    }

    /// Returns dynamic plugin parameters from the published graph.
    ///
    /// The map is shared until the next graph publication; callers must not expect a
    /// fresh deep copy.
    pub fn plugin_parameters(&self) -> Arc<PluginParameterMap> {
        self.graph.plugin_parameters()
    }

    /// Returns the live negotiated audio bus descriptors from the published graph.
    pub fn plugin_bus_descriptors(
        &self,
    ) -> std::collections::HashMap<InstanceId, crate::PluginBusDescriptor> {
        self.graph.current.get().plugin_bus_descriptors()
    }

    pub(crate) fn native_plugin_editor(
        &self,
        instance: InstanceId,
    ) -> Option<crate::NativePluginEditor> {
        let mut editor = self.graph.current.get().native_plugin_editor(instance)?;
        editor.capture_runtime = Some((self.transport.clone(), Arc::clone(&self.rt_metrics)));
        editor.capture_graph = Some((Arc::downgrade(&self.graph.current), instance));
        Some(editor)
    }

    /// Captures live external plug-in states while holding stopped transport.
    /// If play or recording owns transport, returns all external instances as
    /// failed without changing transport or contacting plug-in workers.
    #[cfg(test)]
    pub(crate) fn capture_external_plugin_states(
        &self,
        project: &Project,
    ) -> crate::graph::ExternalPluginStateCapture {
        let control_guard = self.begin_plugin_control_capture();
        self.capture_external_plugin_states_guarded(project, control_guard.as_ref())
    }

    /// Borrows this runtime's callback exclusion; the caller retains it through adoption.
    /// Missing or foreign guards fail capture without contacting plug-in workers.
    pub(crate) fn capture_external_plugin_states_guarded(
        &self,
        project: &Project,
        control_guard: Option<&PluginControlCaptureGuard>,
    ) -> crate::graph::ExternalPluginStateCapture {
        self.capture_except_guarded(project, control_guard, &[])
    }

    pub(crate) fn capture_except_guarded(
        &self,
        project: &Project,
        control_guard: Option<&PluginControlCaptureGuard>,
        excluded: &[InstanceId],
    ) -> crate::graph::ExternalPluginStateCapture {
        if !control_guard.is_some_and(|guard| Arc::ptr_eq(&guard.0, &self.rt_metrics)) {
            return Self::failed_external_plugin_state_capture(project);
        }
        let Some(_capture_guard) = self.transport.begin_plugin_state_capture() else {
            return Self::failed_external_plugin_state_capture(project);
        };
        // The exact guard has closed callback admission and drained the prior
        // callback before either readiness or vendor state can be observed.
        #[cfg(all(test, feature = "test-clap-lifecycle"))]
        crate::service::inline_clap_capture_gap_tests::hooks::readiness_checkpoint();
        // A committed parameter may still exist only in the FIFO or overflow
        // mailbox. Keep its durable override until the real callback applies it;
        // an older vendor snapshot must not clear that override during Save.
        let (pending, eligible): (Vec<_>, Vec<_>) = self
            .live_external_instances()
            .into_iter()
            .filter(|id| !excluded.contains(id))
            .partition(|instance| self.event_sender.has_pending_for(*instance));
        let mut capture = if pending.is_empty() && excluded.is_empty() {
            self.graph
                .current
                .get()
                .capture_external_plugin_states_quiescent(None, Some(&self.transport))
        } else {
            self.graph
                .current
                .get()
                .capture_external_plugin_states_quiescent(Some(&eligible), Some(&self.transport))
        };
        for boundary in &mut capture.sandbox_boundaries {
            if let Some(effect) = project
                .tracks()
                .iter()
                .flat_map(|t| t.chain())
                .find(|e| e.id() == boundary.instance)
            {
                boundary.read_overrides(effect);
            }
        }
        capture.failed_instances.extend(pending);
        capture
    }

    fn failed_external_plugin_state_capture(
        project: &Project,
    ) -> crate::graph::ExternalPluginStateCapture {
        crate::graph::ExternalPluginStateCapture {
            states: Vec::new(),
            failed_instances: project
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .filter(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
                .map(|effect| effect.id())
                .collect(),
            sandbox_boundaries: Vec::new(),
        }
    }

    pub(crate) fn live_external_instances(&self) -> Vec<InstanceId> {
        self.graph.current.get().live_external_instances()
    }

    pub(crate) fn capture_plugin_states_for_edit(
        &self,
        instances: &[InstanceId],
        deadline: Option<Instant>,
    ) -> Option<(
        crate::transport::PluginStateCaptureGuard,
        PluginControlCaptureGuard,
        crate::graph::ExternalPluginStateCapture,
    )> {
        let guard = self.transport.begin_plugin_state_capture()?;
        let control_guard = self.begin_plugin_control_capture()?;
        // Snapshotting before committed control events reach the processor would
        // clear their overrides with an older blob. Retry after the callback drains.
        if instances
            .iter()
            .any(|instance| self.event_sender.has_pending_for(*instance))
        {
            return None;
        }
        let captured = self
            .graph
            .current
            .get()
            .capture_external_plugin_states_with_deadline(
                Some(instances),
                Some(&self.transport),
                deadline,
            );
        Some((guard, control_guard, captured))
    }

    /// Captures siblings while retaining both fences through selected replacement.
    /// The selected member is omitted only for unknown-only, irrecoverable input loss.
    pub(crate) fn capture_plugin_states_for_reinstantiate(
        &self,
        instances: &[InstanceId],
        selected: InstanceId,
    ) -> Option<(
        crate::transport::PluginStateCaptureGuard,
        PluginControlCaptureGuard,
        crate::graph::ExternalPluginStateCapture,
        bool,
    )> {
        let guard = self.transport.begin_plugin_state_capture()?;
        let control_guard = self.begin_plugin_control_capture()?;
        if instances
            .iter()
            .chain(std::iter::once(&selected))
            .any(|instance| self.event_sender.has_pending_for(*instance))
        {
            return None;
        }
        let graph = self.graph.current.get();
        let recover_unknown =
            instances.contains(&selected) && graph.can_reinstantiate_unknown_clap(selected);
        let required = instances
            .iter()
            .copied()
            .filter(|instance| !recover_unknown || *instance != selected)
            .collect::<Vec<_>>();
        let captured =
            graph.capture_external_plugin_states_quiescent(Some(&required), Some(&self.transport));
        Some((guard, control_guard, captured, recover_unknown))
    }

    pub(crate) fn begin_plugin_control_capture(&self) -> Option<PluginControlCaptureGuard> {
        PluginControlCaptureGuard::begin(&self.rt_metrics)
    }

    pub(crate) fn rearm_sandbox_capture_guarded(&self, instance: InstanceId) -> bool {
        let Some(editor) = self.graph.current.get().native_plugin_editor(instance) else {
            return false;
        };
        let revision = self.transport.live_input_revision();
        let result = editor.chain.rearm_input_gap_for_capture(
            || editor.clear_external_notes(),
            || self.transport.live_input_revision() == revision,
        );
        if let Err(error) = &result
            && std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some()
        {
            let reason = match error {
                float_plugin_sandbox::SandboxError::SharedMemory(message)
                    if message == "error unsupported_command" =>
                {
                    "unsupported_command"
                }
                float_plugin_sandbox::SandboxError::SharedMemory(message)
                    if message == "audio re-arm timed out waiting for a clean receipt" =>
                {
                    "receipt_timeout"
                }
                float_plugin_sandbox::SandboxError::SharedMemory(message)
                    if message == "live MIDI arrived during audio re-arm" =>
                {
                    "live_midi_changed"
                }
                float_plugin_sandbox::SandboxError::SharedMemory(message)
                    if message.starts_with("audio re-arm worker acknowledgement failed:") =>
                {
                    "worker_ack_failed"
                }
                float_plugin_sandbox::SandboxError::Unhealthy => "unhealthy_or_gate_busy",
                _ => "other_error",
            };
            eprintln!("plugin_capture instance={instance:?} rearm_reason={reason}");
        }
        result.is_ok()
    }

    pub(crate) fn capture_controls_ready_for(&self, instance: InstanceId) -> bool {
        !self.rt_metrics.callback_active.load(Ordering::Acquire)
            && !self.event_sender.has_pending_for(instance)
    }

    pub(crate) fn sandbox_capture_targets(
        &self,
        project: &float_core::Project,
    ) -> Vec<crate::plugin_capture::SandboxCaptureTarget> {
        let mut targets = self.graph.current.get().sandbox_capture_targets(project);
        for target in &mut targets {
            if !self.capture_controls_ready_for(target.effect.id()) {
                target.editor_token = None;
            }
        }
        targets
    }

    pub(crate) fn matches_sandbox_capture_target(
        &self,
        target: &crate::plugin_capture::SandboxCaptureTarget,
    ) -> bool {
        self.graph
            .current
            .get()
            .matches_sandbox_capture_target(target)
    }

    pub(crate) fn capture_hosted_plugin_states(
        &self,
        project: &Project,
        control_guard: Option<&PluginControlCaptureGuard>,
    ) -> crate::graph::ExternalPluginStateCapture {
        if !control_guard.is_some_and(|guard| Arc::ptr_eq(&guard.0, &self.rt_metrics)) {
            return crate::graph::ExternalPluginStateCapture {
                states: Vec::new(),
                failed_instances: project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .filter(|effect| effect.plugin_id().backend == PluginBackendKind::Clap)
                    .map(|effect| effect.id())
                    .collect(),
                sandbox_boundaries: Vec::new(),
            };
        }
        // Recheck at async sandbox completion: edits may have queued CLAP
        // writes while the worker was acquiring the other processors' state.
        let (pending, eligible): (Vec<_>, Vec<_>) = project
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .filter(|effect| effect.plugin_id().backend == PluginBackendKind::Clap)
            .map(|effect| effect.id())
            .partition(|instance| self.event_sender.has_pending_for(*instance));
        let mut capture = self
            .graph
            .current
            .get()
            .capture_hosted_plugin_states(Some(&eligible));
        capture.failed_instances.extend(pending);
        capture
    }

    /// Drains lock-free post-fader peaks accumulated by the RT graph.
    pub fn take_track_meters(&self) -> Vec<(TrackId, f32, f32)> {
        self.graph.take_track_meters()
    }

    /// Returns Service-side LUFS and true-peak analysis for the master output.
    pub fn master_meter(&self) -> MasterMeterSnapshot {
        self.graph.master_meter()
    }

    /// Returns the latest Service-side master FFT spectrum.
    pub fn master_spectrum(&self) -> MasterSpectrumSnapshot {
        self.graph.master_spectrum()
    }

    /// Drains peak gain reduction for built-in dynamics instances.
    pub fn take_gain_reduction_meters(&self) -> Vec<GainReductionSnapshot> {
        self.graph.take_gain_reduction_meters()
    }

    /// Reads one built-in instance's editor meters from the live graph.
    pub fn instance_meters(&self, instance: InstanceId) -> Option<InstanceMeterSnapshot> {
        self.graph.instance_meters(instance)
    }

    /// Auditions an uncommitted built-in parameter value in the live graph.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: &str,
        value: f64,
    ) -> bool {
        self.graph
            .preview_effect_parameter(instance, parameter, value)
    }

    // Publishes only a compiled, fixed-latency Music automation target.
    pub(crate) fn publish_music_automation_event(
        &mut self,
        event: crate::BlockEvent,
    ) -> Result<bool, crate::EventQueueError> {
        if !self
            .graph
            .current
            .get()
            .accepts_music_automation_event(event)
        {
            return Ok(false);
        }
        self.event_sender.send_validated(1, event)?;
        Ok(true)
    }

    /// Checks that an automated parameter does not require PDC re-resolution.
    pub fn automation_parameter_is_latency_safe(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> bool {
        self.graph
            .automation_parameter_is_latency_safe(instance, parameter)
    }

    /// Plays one note on a built-in instrument for audition.
    pub fn trigger_instrument_note(
        &mut self,
        instance: InstanceId,
        note: u8,
        velocity: u8,
    ) -> bool {
        if note > 127 || velocity > 127 || !self.graph.can_trigger_instrument_note(instance) {
            return false;
        }
        let accepted = self
            .event_sender
            .send(
                1,
                crate::BlockEvent {
                    sample_offset: 0,
                    event: crate::RtEvent::InstrumentNote {
                        instance,
                        note,
                        velocity,
                    },
                },
            )
            .is_ok();
        if !accepted && velocity == 0 {
            self.graph.request_instance_live_midi_reset(instance);
        }
        accepted
    }

    /// Kills one sandbox child process for crash-containment regression tests.
    #[doc(hidden)]
    pub fn kill_sandbox_child_for_test(&self, instance_id: InstanceId) -> bool {
        self.graph.kill_sandbox_child_for_test(instance_id)
    }

    /// Performs v3.2 §2 ordered final retirement after the backend stream is dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, RuntimeShutdownError> {
        let (processed_blocks, callback_timing, worker_xrun_count) = self.rt_metrics.summary();
        let (graph_swaps, graphs_retired) = self.graph.shutdown()?;
        Ok(RuntimeMetrics {
            graph_swaps,
            graphs_retired,
            processed_blocks,
            xrun_count: callback_timing.xrun_count.saturating_add(worker_xrun_count),
            callback_worst_ns: callback_timing.max_ns,
            callback_timing_kind: callback_timing.kind,
            callback_median_ns: callback_timing.median_ns,
            callback_p99_ns: callback_timing.p99_ns,
        })
    }
}

#[derive(Clone, Default)]
struct ActiveClick {
    buffer: Option<Arc<Vec<f32>>>,
    offset: usize,
    trigger_frame: usize,
    gain: f32,
}

#[derive(Clone, Copy, Default)]
struct OutputTransition {
    from: [f32; 2],
    remaining: u32,
    total: u32,
    last: [f32; 2],
    initialized: bool,
}

/// Track count at or below which the automatic Music pool stays serial.
///
/// With callback-thread work sharing the pool cannot be slower than serial by more than
/// its fixed publication/mix overhead; this threshold keeps very small graphs, where that
/// overhead is not amortized, on the serial renderer.
pub(crate) const AUTOMATIC_SERIAL_TRACK_THRESHOLD: usize = 7;

/// Worker threads for the automatic Music pool: the callback thread renders too, so
/// `workers + 1` cores share the tracks. Bounded by the process worker budget and kept
/// below the core count so the device, UI and plug-in threads keep headroom.
pub(crate) fn automatic_worker_count() -> usize {
    std::thread::available_parallelism()
        .map_or(2, std::num::NonZeroUsize::get)
        .saturating_sub(1)
        .div_ceil(3)
        .clamp(1, AUTOMATIC_MAX_WORKERS)
}

const AUTOMATIC_MAX_WORKERS: usize = 4;

pub(crate) fn automatic_worker_pool_config(workers: usize) -> WorkerPoolConfig {
    let config = WorkerPoolConfig::new(workers, 4096, 256, usize::MAX)
        .with_serial_track_threshold(AUTOMATIC_SERIAL_TRACK_THRESHOLD);
    #[cfg(target_os = "macos")]
    let config =
        config.with_scheduling_request(crate::worker_pool::SchedulingLevel::MacOsTimeConstraint);
    config
}

/// RT-owned processor. Only this type reads `SharedCell` and consumes block events.
pub struct RtProcessor {
    current: Arc<SharedCell<CompiledGraph>>,
    active_graph: Option<Shared<CompiledGraph>>,
    activation_baseline_graph: Option<Shared<CompiledGraph>>,
    transport: Arc<TransportState>,
    events: RtEventReceiver,
    /// Master output tap; `None` only if a runtime detached two processors (impossible).
    output_tap: Option<crate::OutputTapSink>,
    render_frame_cursor: u64,
    processed_blocks: u64,
    rt_metrics: Arc<RtMetricsProbe>,
    worker_pool: Option<DeadlineWorkerPool>,
    automatic_worker_budget: bool,
    active_clicks: [ActiveClick; 4],
    loop_ramp_in_remaining: u32,
    transition: OutputTransition,
    active_parameter_revision: u64,
    active_seek_epoch: u64,
    /// Last seek whose old-position audio was dropped from the playing graph.
    cleared_seek_epoch: u64,
    last_loop_region: (bool, u64, u64),
    last_callback_position: u64,
    active_stop_epoch: u64,
    // Observing a stop is not delivery: graph adoption or PDC can defer rendering.
    pending_timeline_stop_release: bool,
    transport_epoch: u64,
    timeline_epoch: u64,
    activation_transport_snapshot: Option<FrozenTransportIdentity>,
    last_rendered_transport_snapshot: Option<FrozenTransportIdentity>,
    quiesce_started_at: Option<Instant>,
    post_render_seek_for_test: Option<(TransportControl, u64)>,
    /// Outcome of the most recent adoption-time PDC history copy.
    pdc_history_copy: crate::graph::PdcHistoryCopy,
}

impl RtProcessor {
    /// Processes one interleaved stereo callback without allocation, locking, or I/O.
    ///
    /// Every exit path, including the silent early returns, feeds the master output tap so
    /// a capture is an exact copy of what the backend received.
    pub fn process(&mut self, output: &mut [f32]) {
        let callback_metrics = Arc::clone(&self.rt_metrics);
        if callback_metrics
            .capture_callback_gate
            .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            #[cfg(all(test, feature = "test-clap-lifecycle"))]
            crate::service::inline_clap_capture_gap_tests::hooks::callback_denied();
            output.fill(0.0);
            if let Some(tap) = &mut self.output_tap {
                tap.push(output);
            }
            return;
        }
        callback_metrics
            .callback_active
            .store(true, Ordering::Release);
        struct CallbackGuard<'a>(&'a RtMetricsProbe);
        impl Drop for CallbackGuard<'_> {
            fn drop(&mut self) {
                self.0.callback_active.store(false, Ordering::Release);
                self.0
                    .capture_callback_gate
                    .fetch_and(!1, Ordering::Release);
            }
        }
        let _callback_guard = CallbackGuard(&callback_metrics);
        let started = Instant::now();
        if self.automatic_worker_budget
            && let Some(pool) = &mut self.worker_pool
        {
            pool.configure_live_callback_budget(
                output.len() / 2,
                self.rt_metrics.sample_rate.load(Ordering::Acquire),
            );
        }
        self.process_untapped(output, started);
        // One physical callback boundary, after all graph chunks and workers.
        // Per-child publication only sets flags; fan-out owns the child wakes.
        float_plugin_sandbox::flush_audio_wakes();
        // Receiver offsets belong to this admitted physical callback, not to
        // graph chunks or loop/transport segments. Keep this under CallbackGuard
        // so capture cannot observe a partially completed callback boundary.
        if !output.is_empty() && output.len().is_multiple_of(2) {
            self.events.finish_callback();
        }
        if !self.rt_metrics.quiescing.load(Ordering::Acquire) {
            self.render_frame_cursor = self
                .render_frame_cursor
                .saturating_add((output.len() / 2) as u64);
        }
        if let Some(tap) = &mut self.output_tap {
            tap.push(output);
        }
        let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let sample_rate = self.rt_metrics.sample_rate.load(Ordering::Acquire).max(1);
        let frames = output.len() / 2;
        let deadline_ns = u64::try_from(frames)
            .unwrap_or(u64::MAX)
            .saturating_mul(1_000_000_000)
            / sample_rate;
        self.rt_metrics
            .callback_timing
            .record_measurement(elapsed_ns, deadline_ns);
        self.rt_metrics.worker_xrun_count.store(
            self.worker_pool
                .as_ref()
                .map_or(0, DeadlineWorkerPool::xrun_count),
            Ordering::Release,
        );
    }

    fn process_untapped(&mut self, output: &mut [f32], callback_started_at: Instant) {
        if !output.len().is_multiple_of(2) {
            output.fill(0.0);
            return;
        }
        let playing = self.transport.playing();
        let recording = self.transport.recording();
        let position_snapshot = self.transport.position_snapshot();
        // Keep the last coherent timeline while a non-RT seek is preempted.
        // This callback cannot publish against that unavailable identity.
        let mut position = position_snapshot.map_or(self.last_callback_position, |s| s.position);
        let initial_position = position;
        let seek_epoch = position_snapshot.map_or(self.active_seek_epoch, |s| s.seek_epoch);
        let stop_epoch = self.transport.stop_epoch();
        let stop_changed = stop_epoch != self.active_stop_epoch;
        if stop_changed {
            self.active_stop_epoch = stop_epoch;
            self.pending_timeline_stop_release = true;
        }
        let seek_changed = seek_epoch != self.active_seek_epoch;
        if seek_changed || stop_changed {
            self.timeline_epoch = self.timeline_epoch.wrapping_add(1);
            self.transport_epoch = self.transport_epoch.wrapping_add(1);
        }
        if seek_changed {
            self.transition.remaining = 0;
            self.transition.initialized = false;
            self.active_seek_epoch = seek_epoch;
        }
        self.last_loop_region = self.transport.loop_region_or(self.last_loop_region);
        // Keep the configured cycle intact, including edits during capture. Only
        // the effective render timeline is linear for a continuous audio take.
        let (configured_loop, loop_start, loop_end) = self.last_loop_region;
        let loop_enabled = configured_loop && !self.transport.linear_audio();

        // Take adoption ownership before reading the published graph, so a Service
        // publication cannot replace it between this read and the adoption below.
        let adoption_metrics = Arc::clone(&self.rt_metrics);
        let adoption = CallbackAdoption::try_acquire(&adoption_metrics);
        let published = self.current.get();
        let published_changed = self
            .active_graph
            .as_ref()
            .is_none_or(|active| active.generation() != published.generation());
        // A Service publication is selecting its processors from the graph this callback
        // renders. Keep rendering that graph without adopting; with nothing adopted yet,
        // or with a quiesce in progress, stay silent and leave the quiesce untouched.
        let rendering_unadopted = adoption.is_none() && published_changed;
        if rendering_unadopted
            && (self.active_graph.is_none()
                || self.quiesce_started_at.is_some()
                || self.activation_transport_snapshot.is_some()
                || self.rt_metrics.quiescing.load(Ordering::Acquire)
                || self.rt_metrics.deferred_reason.load(Ordering::Acquire) != 0)
        {
            output.fill(0.0);
            return;
        }
        let changed = adoption.is_some() && published_changed;
        let admits_transport_change = self
            .rt_metrics
            .admits_transport_change
            .load(Ordering::Acquire);
        let candidate_replaced_before_first_callback = self.active_graph.is_none()
            && self
                .activation_baseline_graph
                .as_ref()
                .is_some_and(|baseline| baseline.generation() != published.generation());
        let transport_snapshot = FrozenTransportIdentity {
            position: initial_position,
            seek_epoch,
            stop_epoch,
            playing,
            loop_start,
            loop_end,
            loop_enabled,
            recording,
        };
        let shared_sandbox = (changed && self.active_graph.is_some()
            || candidate_replaced_before_first_callback)
            && self.active_graph.as_ref().map_or_else(
                || {
                    self.activation_baseline_graph
                        .as_ref()
                        .is_some_and(|baseline| baseline.has_shared_sandbox_instances(&published))
                },
                |active| active.has_shared_sandbox_instances(&published),
            );
        let shared_core_state = changed
            && self
                .active_graph
                .as_ref()
                .is_some_and(|graph| graph.shares_state_lease_with(&published));
        let worker_busy = self
            .worker_pool
            .as_mut()
            .is_some_and(|pool| !pool.poll_quiescent());
        if worker_busy && shared_core_state {
            let watermark = self
                .worker_pool
                .as_ref()
                .map_or(self.render_frame_cursor, |pool| {
                    pool.submitted_render_end().max(self.render_frame_cursor)
                });
            if self.rt_metrics.quiescing_render_end.load(Ordering::Relaxed) == 0 {
                self.rt_metrics
                    .quiescing_render_end
                    .store(watermark, Ordering::Relaxed);
            }
            self.rt_metrics.quiescing.store(true, Ordering::Release);
            self.rt_metrics.deferred_reason.store(1, Ordering::Release);
            self.rt_metrics
                .deferred_callbacks
                .fetch_add(1, Ordering::Relaxed);
            output.fill(0.0);
            return;
        }
        if shared_sandbox
            && let Some(active) = self
                .active_graph
                .as_ref()
                .or(self.activation_baseline_graph.as_ref())
        {
            self.quiesce_started_at.get_or_insert_with(Instant::now);
            let frozen = self
                .activation_transport_snapshot
                .get_or_insert(transport_snapshot);
            // The Service never republishes for a moved transport, so refusing its
            // graph here would stay silent forever. The barrier below still proves
            // that every helper is idle. After a seek or stop the epoch differs, so
            // receipts of the old position are rejected and staged audio is dropped.
            if !admits_transport_change
                && (*frozen != transport_snapshot
                    || self
                        .rt_metrics
                        .published_loop_change
                        .load(Ordering::Acquire)
                    || self
                        .last_rendered_transport_snapshot
                        .is_some_and(|last| last != transport_snapshot))
            {
                self.rt_metrics.deferred_reason.store(2, Ordering::Release);
            }
            active.begin_sandbox_activation_quiesce(&published);
        }
        if shared_sandbox
            && !admits_transport_change
            && self.rt_metrics.deferred_reason.load(Ordering::Acquire) == 2
        {
            if self.rt_metrics.quiescing_render_end.load(Ordering::Relaxed) == 0 {
                let watermark = self
                    .worker_pool
                    .as_ref()
                    .map_or(self.render_frame_cursor, |pool| {
                        pool.submitted_render_end().max(self.render_frame_cursor)
                    });
                self.rt_metrics
                    .quiescing_render_end
                    .store(watermark, Ordering::Relaxed);
            }
            self.rt_metrics.quiescing.store(true, Ordering::Release);
            self.rt_metrics
                .deferred_callbacks
                .fetch_add(1, Ordering::Relaxed);
            output.fill(0.0);
            return;
        }
        // The old core worker watermark is drained before helper admission closes.
        // No new old-plan work is submitted while this candidate remains published.
        let sandbox_recreate_required = shared_sandbox
            && self
                .active_graph
                .as_ref()
                .or(self.activation_baseline_graph.as_ref())
                .is_some_and(|graph| graph.sandbox_activation_recreate_required(&published));
        if sandbox_recreate_required {
            let watermark = self
                .worker_pool
                .as_ref()
                .map_or(self.render_frame_cursor, |pool| {
                    pool.submitted_render_end().max(self.render_frame_cursor)
                });
            if self.rt_metrics.quiescing_render_end.load(Ordering::Relaxed) == 0 {
                self.rt_metrics
                    .quiescing_render_end
                    .store(watermark, Ordering::Relaxed);
            }
            self.rt_metrics.quiescing.store(true, Ordering::Release);
            self.rt_metrics.deferred_reason.store(2, Ordering::Release);
            self.rt_metrics
                .deferred_callbacks
                .fetch_add(1, Ordering::Relaxed);
            output.fill(0.0);
            return;
        }
        let sandbox_busy = shared_sandbox
            && self
                .active_graph
                .as_ref()
                .or(self.activation_baseline_graph.as_ref())
                .is_some_and(|graph| !graph.sandbox_activation_quiescent(&published));
        let shared_core_state_busy = changed
            && self.active_graph.as_ref().is_some_and(|graph| {
                graph.shares_state_lease_with(&published) && !graph.state_is_quiescent()
            });
        if changed && ((worker_busy && shared_core_state) || sandbox_busy || shared_core_state_busy)
        {
            if sandbox_busy
                && self.quiesce_started_at.is_some_and(|started| {
                    started.elapsed().as_nanos()
                        >= u128::from(
                            self.rt_metrics
                                .activation_timeout_ns
                                .load(Ordering::Acquire),
                        )
                })
            {
                self.rt_metrics.deferred_reason.store(3, Ordering::Release);
            }
            let watermark = self
                .worker_pool
                .as_ref()
                .map_or(self.render_frame_cursor, |pool| {
                    pool.submitted_render_end().max(self.render_frame_cursor)
                });
            if self.rt_metrics.quiescing_render_end.load(Ordering::Relaxed) == 0 {
                self.rt_metrics
                    .quiescing_render_end
                    .store(watermark, Ordering::Relaxed);
            }
            self.rt_metrics.quiescing.store(true, Ordering::Release);
            if self.rt_metrics.deferred_reason.load(Ordering::Acquire) != 3 {
                self.rt_metrics.deferred_reason.store(1, Ordering::Release);
            }
            self.rt_metrics
                .deferred_callbacks
                .fetch_add(1, Ordering::Relaxed);
            output.fill(0.0);
            return;
        }
        // Fixed-PDC history lives in per-graph delay lines. Copy it from the graph this
        // callback actually rendered, never from an intermediate published graph that
        // was replaced before adoption. A seek, stop, or loop breaks continuity.
        let pdc_history_continuous = changed
            && playing
            && !(loop_enabled && loop_start < loop_end)
            && self.last_rendered_transport_snapshot == Some(transport_snapshot);
        if pdc_history_continuous && let Some(active) = self.active_graph.as_ref() {
            let copy = if worker_busy && active.pdc_history_copy_applicable(&published) {
                crate::graph::PdcHistoryCopy::Busy
            } else {
                active.copy_pdc_history_into(&published)
            };
            self.pdc_history_copy = copy;
            if self.pdc_history_copy == crate::graph::PdcHistoryCopy::Busy {
                // An old core worker or lease holder may still write the source history.
                let watermark = self
                    .worker_pool
                    .as_ref()
                    .map_or(self.render_frame_cursor, |pool| {
                        pool.submitted_render_end().max(self.render_frame_cursor)
                    });
                if self.rt_metrics.quiescing_render_end.load(Ordering::Relaxed) == 0 {
                    self.rt_metrics
                        .quiescing_render_end
                        .store(watermark, Ordering::Relaxed);
                }
                self.rt_metrics.quiescing.store(true, Ordering::Release);
                self.rt_metrics.deferred_reason.store(1, Ordering::Release);
                self.rt_metrics
                    .deferred_callbacks
                    .fetch_add(1, Ordering::Relaxed);
                output.fill(0.0);
                return;
            }
        }
        // An unadopted published graph keeps its pending loop change for its own adoption.
        if !rendering_unadopted {
            self.rt_metrics.quiescing.store(false, Ordering::Release);
            self.rt_metrics.deferred_reason.store(0, Ordering::Release);
            self.activation_transport_snapshot = None;
            self.quiesce_started_at = None;
            self.rt_metrics
                .published_loop_change
                .store(false, Ordering::Release);
        }
        if changed {
            if shared_sandbox
                && self.last_rendered_transport_snapshot.is_some_and(|last| {
                    (last.seek_epoch, last.stop_epoch) != (seek_epoch, stop_epoch)
                })
            {
                published.forget_staged_audio();
            }
            let active_generation = published.generation();
            let actual_address = std::ptr::from_ref::<CompiledGraph>(&published) as usize;
            if let Some(active) = self.active_graph.take() {
                published.resume_sandbox_activation_quiesce(&active);
                active.stop_processing_reusing(&published);
                published.start_processing_reusing(Some(&active));
                drop(active);
            } else {
                if let Some(baseline) = self.activation_baseline_graph.take() {
                    published.resume_sandbox_activation_quiesce(&baseline);
                    drop(baseline);
                }
                published.start_processing_reusing(None);
            }
            self.active_parameter_revision = published.parameter_revision();
            self.active_graph = Some(published);
            self.activation_baseline_graph = None;
            self.rt_metrics
                .active_generation
                .store(active_generation, Ordering::Relaxed);
            // Ownership record for Service publication, distinct from the metric above.
            self.rt_metrics
                .actual_generation
                .store(active_generation, Ordering::Release);
            self.rt_metrics
                .actual_graph
                .store(actual_address, Ordering::Release);
            self.rt_metrics.activated.store(true, Ordering::Release);
            self.rt_metrics
                .quiescing_render_end
                .store(0, Ordering::Release);
        } else {
            drop(published);
        }
        drop(adoption);
        let active = self
            .active_graph
            .as_ref()
            .expect("active graph was just installed");
        // A dynamic latency change can outgrow preallocated compensation after
        // the graph is already active. Keep the callback deterministic and silent
        // until a coherent plan succeeds; the graph retains the structured cause.
        if active.last_pdc_failure().is_some() {
            output.fill(0.0);
            return;
        }
        // Audio of the old position stays owed until it is really dropped: a late
        // worker may still write it, and a seek while stopped is heard on play.
        let stale_audio = playing
            && self.cleared_seek_epoch != seek_epoch
            && !active.try_forget_audio_before_seek();
        if playing && !stale_audio {
            self.cleared_seek_epoch = seek_epoch;
        }
        active.set_note_chase_enabled(self.transport.note_chase_enabled());
        // Stopped is not silent. The timeline contributes nothing, but the graph
        // still runs so an auditioned pad, a live note and a ringing tail are
        // heard, and so a preview gesture is audible with the transport parked.
        active.set_timeline_idle(!playing);
        if self.pending_timeline_stop_release {
            active.request_timeline_stop_release();
            self.pending_timeline_stop_release = false;
        }
        if !playing {
            active.render_callback_segment(
                position,
                output,
                &mut self.events,
                TransportRenderContext {
                    playing: false,
                    recording,
                    loop_enabled,
                    loop_start,
                    loop_end,
                    timeline_epoch: self.timeline_epoch,
                    transport_epoch: self.transport_epoch,
                },
                0,
                output.len() / 2,
            );
            if let Some((transport, sample)) = self.post_render_seek_for_test.take() {
                assert!(transport.seek(sample));
            }
            self.last_rendered_transport_snapshot = Some(transport_snapshot);
            return;
        }
        let declick_samples = active.declick_ramp_samples();
        let parameter_revision = active.parameter_revision();
        let parameter_changed = parameter_revision != self.active_parameter_revision;
        if self.transition.initialized && (changed || parameter_changed) {
            self.transition.from = self.transition.last;
            let transition_samples = if parameter_changed {
                active.effect_declick_ramp_samples()
            } else {
                declick_samples
            };
            self.transition.remaining = transition_samples;
            self.transition.total = transition_samples.max(1);
            self.active_parameter_revision = parameter_revision;
        }

        let mut offset = 0;
        let total_frames = output.len() / 2;

        while offset < total_frames {
            let frames_left = total_frames - offset;
            let mut chunk_frames = frames_left;

            if loop_enabled && loop_start < loop_end {
                if position >= loop_end {
                    position = loop_start;
                    self.timeline_epoch = self.timeline_epoch.wrapping_add(1);
                    self.loop_ramp_in_remaining = declick_samples;
                }
                if position < loop_end && position + chunk_frames as u64 > loop_end {
                    chunk_frames = (loop_end - position) as usize;
                }
            }

            if chunk_frames > 0 {
                let chunk_output = &mut output[offset * 2..(offset + chunk_frames) * 2];
                // Workers render the published generation; an unadopted one renders serially.
                // While old audio is still owed nothing renders, so it cannot reach the
                // meters or the block a later deadline miss replays.
                let rendered_by_workers = self.worker_pool.as_mut().is_some_and(|pool| {
                    !stale_audio
                        && !rendering_unadopted
                        && self.events.peek().is_none()
                        && pool.try_render_callback(
                            active,
                            crate::worker_pool::ParallelRenderContext {
                                timeline_start: position,
                                render_start: self
                                    .render_frame_cursor
                                    .saturating_add(offset as u64),
                                transport: TransportRenderContext {
                                    playing: true,
                                    recording,
                                    loop_enabled,
                                    loop_start,
                                    loop_end,
                                    timeline_epoch: self.timeline_epoch,
                                    transport_epoch: self.transport_epoch,
                                },
                                callback_started_at,
                            },
                            chunk_output,
                        )
                });
                if stale_audio {
                    chunk_output.fill(0.0);
                    active.capture_master_output(chunk_output);
                } else if !rendered_by_workers {
                    active.render_callback_segment(
                        position,
                        chunk_output,
                        &mut self.events,
                        TransportRenderContext {
                            playing: true,
                            recording,
                            loop_enabled,
                            loop_start,
                            loop_end,
                            timeline_epoch: self.timeline_epoch,
                            transport_epoch: self.transport_epoch,
                        },
                        offset,
                        total_frames,
                    );
                } else {
                    active.capture_master_output(chunk_output);
                }

                if self.transport.metronome_enabled() {
                    let tempo_map = &active.tempo_map;
                    let meter_map = &active.meter_map;

                    let s_start = position;
                    let s_end = position + chunk_frames as u64;

                    let b_start = tempo_map.sample_to_beat(
                        SampleTime::new(s_start as i64).unwrap_or(SampleTime::ZERO),
                    );
                    let mut grid_line = meter_map.grid_line_at_or_after(b_start);

                    loop {
                        let check_sample =
                            tempo_map.beat_to_sample(grid_line.position()).get() as u64;
                        if check_sample >= s_end {
                            break;
                        }
                        if check_sample >= s_start {
                            let trigger_frame = (check_sample - s_start) as usize;

                            let buffer = if grid_line.is_bar() || grid_line.is_group() {
                                Arc::clone(&active.accent_click)
                            } else {
                                Arc::clone(&active.normal_click)
                            };

                            if let Some(slot) =
                                self.active_clicks.iter_mut().find(|c| c.buffer.is_none())
                            {
                                slot.buffer = Some(buffer);
                                slot.offset = 0;
                                slot.trigger_frame = trigger_frame;
                                // Give within-bar group starts the accent timbre without
                                // making them as strong as the downbeat.
                                slot.gain = if grid_line.is_group() { 0.7 } else { 1.0 };
                            }
                        }
                        let Some(next_tick) = grid_line.position().get().checked_add(1) else {
                            break;
                        };
                        let Ok(next_position) = BeatTick::new(next_tick) else {
                            break;
                        };
                        grid_line = meter_map.grid_line_at_or_after(next_position);
                    }

                    let volume = self.transport.metronome_volume();
                    for f in 0..chunk_frames {
                        for slot in &mut self.active_clicks {
                            if let Some(buf) =
                                slot.buffer.as_ref().filter(|_| f >= slot.trigger_frame)
                            {
                                let click_offset = slot.offset;
                                if click_offset * 2 < buf.len() {
                                    let l_val = buf[click_offset * 2];
                                    let r_val = buf[click_offset * 2 + 1];
                                    let gain = slot.gain * volume;
                                    chunk_output[f * 2] += l_val * gain;
                                    chunk_output[f * 2 + 1] += r_val * gain;
                                    slot.offset += 1;
                                } else {
                                    slot.buffer = None;
                                }
                            }
                        }
                    }
                    // Trigger offsets are relative to this chunk, not the next one.
                    // Carrying them forward inserts silence into clicks crossing a block.
                    for slot in &mut self.active_clicks {
                        slot.trigger_frame = 0;
                    }
                } else {
                    for slot in &mut self.active_clicks {
                        slot.buffer = None;
                    }
                }

                if loop_enabled && loop_start < loop_end {
                    for frame in 0..chunk_frames {
                        let sample = position.saturating_add(frame as u64);
                        let fade_out = loop_end
                            .saturating_sub(sample)
                            .min(u64::from(declick_samples));
                        let out_gain = fade_out as f32 / declick_samples as f32;
                        let in_gain = if self.loop_ramp_in_remaining == 0 {
                            1.0
                        } else {
                            let elapsed =
                                declick_samples.saturating_sub(self.loop_ramp_in_remaining) as f32;
                            self.loop_ramp_in_remaining =
                                self.loop_ramp_in_remaining.saturating_sub(1);
                            elapsed / declick_samples as f32
                        };
                        let gain = out_gain.min(in_gain).clamp(0.0, 1.0);
                        chunk_output[frame * 2] *= gain;
                        chunk_output[frame * 2 + 1] *= gain;
                    }
                } else {
                    self.loop_ramp_in_remaining = 0;
                }

                position = position.saturating_add(chunk_frames as u64);
                offset += chunk_frames;
            } else {
                break;
            }
        }

        // ラップ直後に loop_end に到達している可能性を考慮し、再度ラップ
        if loop_enabled && loop_start < loop_end && position >= loop_end {
            position = loop_start;
            self.timeline_epoch = self.timeline_epoch.wrapping_add(1);
            self.loop_ramp_in_remaining = declick_samples;
        }

        // A committed parameter event is consumed at sample offset zero inside render_block.
        // Detect that revision here as well so the block containing the change is de-clicked,
        // rather than noticing one callback too late.
        let rendered_parameter_revision = active.parameter_revision();
        if self.transition.initialized
            && rendered_parameter_revision != self.active_parameter_revision
        {
            self.transition.from = self.transition.last;
            let transition_samples = active.effect_declick_ramp_samples();
            self.transition.remaining = transition_samples;
            self.transition.total = transition_samples.max(1);
        }
        self.active_parameter_revision = rendered_parameter_revision;

        for frame in output.as_chunks_mut::<2>().0 {
            if self.transition.remaining > 0 {
                let elapsed = self
                    .transition
                    .total
                    .saturating_sub(self.transition.remaining) as f32;
                let mix = elapsed / self.transition.total as f32;
                frame[0] = self.transition.from[0] + (frame[0] - self.transition.from[0]) * mix;
                frame[1] = self.transition.from[1] + (frame[1] - self.transition.from[1]) * mix;
                self.transition.remaining = self.transition.remaining.saturating_sub(1);
            }
            self.transition.last = *frame;
            self.transition.initialized = true;
        }

        self.last_callback_position = position;
        self.transport
            .advance_if_unchanged(position_snapshot, position);
        if let Some((transport, sample)) = self.post_render_seek_for_test.take() {
            assert!(transport.seek(sample));
        }
        let mut rendered_snapshot = transport_snapshot;
        rendered_snapshot.position = position;
        self.last_rendered_transport_snapshot = Some(rendered_snapshot);
        self.processed_blocks = self.processed_blocks.saturating_add(1);
        self.rt_metrics
            .processed_blocks
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Returns the number of callbacks processed while transport was playing.
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// Number of source-track renders completed on actual worker threads.
    pub fn worker_rendered_track_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::rendered_track_count)
    }

    /// Source-track renders the callback thread performed itself through work sharing.
    pub fn rt_rendered_track_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::rt_rendered_track_count)
    }

    /// Idle spin iterations of worker threads (bounded per wake; zero when parked).
    pub fn worker_idle_spin_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::worker_idle_spin_count)
    }

    /// Number of times worker threads blocked on their wake primitive.
    pub fn worker_park_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::worker_park_count)
    }

    #[doc(hidden)]
    pub fn set_worker_pool_rt_participation_for_test(&mut self, enabled: bool) {
        if let Some(pool) = &mut self.worker_pool {
            pool.set_rt_participation_for_test(enabled);
        }
    }

    /// Returns worker-pool deadline misses observed by this RT processor.
    pub fn xrun_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::xrun_count)
    }

    #[cfg(test)]
    pub(crate) fn worker_job_quiescent_for_test(&self) -> bool {
        self.worker_pool
            .as_ref()
            .is_none_or(DeadlineWorkerPool::is_quiescent)
    }

    #[cfg(test)]
    pub(crate) fn workers_claimed_for_test(&self) -> bool {
        self.worker_pool
            .as_ref()
            .is_some_and(|pool| pool.worker_claimed_for_test(pool.submission_watermark_for_test()))
    }

    #[doc(hidden)]
    pub fn hold_worker_pool_for_test(&mut self, hold: bool) {
        if let Some(pool) = &self.worker_pool {
            pool.hold_for_test(hold);
        }
    }

    /// Arms a one-shot atomic seek at the post-render, pre-snapshot test boundary.
    #[doc(hidden)]
    pub fn seek_after_render_for_test(&mut self, transport: TransportControl, sample: u64) {
        self.post_render_seek_for_test = Some((transport, sample));
    }

    #[doc(hidden)]
    pub fn worker_submission_watermark_for_test(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::submission_watermark_for_test)
    }

    #[cfg(test)]
    pub(crate) fn active_graph_for_test(&self) -> Option<&CompiledGraph> {
        self.active_graph.as_deref()
    }

    /// Returns the actual adopted sandbox chain for non-RT integration tests.
    #[cfg(feature = "test-activation-publisher")]
    #[doc(hidden)]
    pub fn adopted_sandbox_chain_for_test(
        &self,
        instance: InstanceId,
    ) -> Option<Arc<float_plugin_sandbox::SandboxGainChain>> {
        self.active_graph.as_ref()?.sandbox_chain_for_test(instance)
    }

    #[doc(hidden)]
    pub fn active_generation_for_test(&self) -> Option<u64> {
        self.active_graph.as_ref().map(|graph| graph.generation())
    }

    /// Outcome of the most recent adoption-time PDC history copy.
    #[cfg(test)]
    pub(crate) fn pdc_history_copy_for_test(&self) -> crate::graph::PdcHistoryCopy {
        self.pdc_history_copy
    }

    #[doc(hidden)]
    pub fn sandbox_submission_sequence_for_test(&self, instance: InstanceId) -> Option<u64> {
        self.active_graph
            .as_ref()?
            .sandbox_submission_sequence_for_test(instance)
    }

    /// Observes the final input's reset acknowledgement without driving another callback.
    #[doc(hidden)]
    pub fn sandbox_reset_completed_for_test(&self, instance: InstanceId) -> Option<bool> {
        Some(
            self.active_graph
                .as_ref()?
                .sandbox_ref_for_test(instance)?
                .input_reset_completed_for_test(),
        )
    }

    /// Observes final slot ownership without consuming the response.
    #[doc(hidden)]
    pub fn sandbox_output_ready_for_test(&self, instance: InstanceId) -> Option<bool> {
        Some(
            self.active_graph
                .as_ref()?
                .sandbox_ref_for_test(instance)?
                .final_output_ready_for_test(),
        )
    }

    /// Reads actual helper completion outside a callback; never waits or consumes a receipt.
    #[doc(hidden)]
    pub fn sandbox_submission_completed_for_test(&self, instance: InstanceId) -> Option<bool> {
        self.active_graph
            .as_ref()?
            .sandbox_submission_completed_for_test(instance)
    }

    #[doc(hidden)]
    pub fn sandbox_activation_quiescent_for_test(&self, instance: InstanceId) -> Option<bool> {
        self.active_graph
            .as_ref()?
            .sandbox_activation_quiescent_for_test(instance)
    }

    /// Replaces the worker pool's wall-clock callback budget for subsequent callbacks.
    #[cfg(test)]
    pub(crate) fn set_worker_pool_callback_budget_for_test(
        &mut self,
        budget: crate::worker_pool::CallbackBudget,
    ) {
        if let Some(pool) = &mut self.worker_pool {
            pool.set_callback_budget_for_test(budget);
        }
    }

    #[doc(hidden)]
    pub fn set_worker_pool_deadline_spin_limit_for_test(&mut self, limit: usize) {
        if let Some(pool) = &mut self.worker_pool {
            pool.set_deadline_spin_limit_for_test(limit);
        }
    }

    #[doc(hidden)]
    pub fn force_next_worker_pool_miss_for_test(&mut self) {
        if let Some(pool) = &mut self.worker_pool {
            pool.force_next_miss_for_test();
        }
    }

    #[doc(hidden)]
    pub fn force_next_worker_pool_generation_mismatch_for_test(&mut self) {
        if let Some(pool) = &mut self.worker_pool {
            pool.force_next_generation_mismatch_for_test();
        }
    }

    /// Converts this processor into the backend-neutral callback type.
    pub fn into_callback(mut self) -> RtCallback {
        Box::new(move |output| self.process(output))
    }
}

impl Drop for RtProcessor {
    fn drop(&mut self) {
        // Clear the ownership record before releasing the graph it names, so the
        // Service never matches an address this processor no longer keeps alive.
        self.rt_metrics.actual_graph.store(0, Ordering::Release);
        if let Some(active) = self.active_graph.take() {
            active.stop_processing();
        }
    }
}

#[cfg(test)]
mod plugin_parameter_cache_tests {
    use super::*;
    use crate::{AutomationWrite, BlockEvent, GraphCompileError, GraphCompiler, PlaybackMedia};
    use float_core::{
        AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
        ClipPlacement, Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode,
        MidiClipContent, MidiEvent, MidiEventKind, MixerState, Note, PluginBackendKind, PluginId,
        Project, ProjectId, ProjectMeta, SampleTime, TICKS_PER_QUARTER, TempoMap, TimeSignature,
        Track, TrackId, TrackKind, TrackMixState,
    };

    const FOREIGN_ID: u128 = 0x71_001;
    const BUILTIN_ID: u128 = 0x71_002;
    const TRACK_ID: u128 = 0x71_003;
    const CLIP_ID: u128 = 0x71_004;
    const MEDIA_ID: u128 = 0x71_005;
    const EXTRA_FOREIGN_ID: u128 = 0x71_006;

    fn project(
        track_gain: f64,
        clip_gain: f64,
        foreign_value: f64,
        include_extra_foreign: bool,
    ) -> (Project, PlaybackMedia) {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(MEDIA_ID));
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(vec![0.25_f32; 256], 2, sample_rate).unwrap(),
        )]);
        let clip_len = BeatTick::new(TICKS_PER_QUARTER).unwrap();
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(CLIP_ID)),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical { len: clip_len },
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    SampleTime::ZERO,
                    128,
                    float_core::StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::new(clip_gain).unwrap(),
        )
        .unwrap();

        let mut foreign = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(FOREIGN_ID)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Sandbox gain",
            0,
        );
        foreign.set_param("vst3:0".into(), foreign_value);
        let builtin = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.reverb".into(),
            },
            "Reverb",
            0,
        );
        let mut effects = vec![foreign, builtin];
        if include_extra_foreign {
            effects.push(EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(EXTRA_FOREIGN_ID)),
                PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "dev.floatdaw.sandbox-gain-test".into(),
                },
                "Second sandbox gain",
                0,
            ));
        }
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(TRACK_ID)),
            TrackKind::Audio,
            "Audio",
            vec![clip],
            effects,
            Vec::new(),
            TrackMixState {
                volume: Db::new(track_gain).unwrap(),
                ..TrackMixState::default()
            },
        );
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(FOREIGN_ID + 1)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "test-proxy",
                "test-hash",
                MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        (project, media)
    }

    #[test]
    fn activation_admission_busy_error_does_not_prescribe_recovery() {
        assert_eq!(
            crate::EngineServiceError::GraphActivationNotAdmissible.to_string(),
            "audio graph activation is busy; retry the edit"
        );
    }

    #[test]
    fn activation_admission_distinguishes_input_gap_recovery_from_busy() {
        use float_plugin_sandbox::SandboxBusBuffer;

        let (project, media) = project(0.0, 0.0, 0.5, false);
        let compiler = GraphCompiler::default();
        let graph = compiler.compile(&project, &media, 1).unwrap();
        let chain = Arc::clone(&graph.sandbox_capture_targets(&project)[0].chain);
        chain.process_block_rt(64);
        let wait = || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !chain.input_submission_completed_for_test() && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(chain.input_submission_completed_for_test());
        };
        wait();
        // A rejected packet advances the producer interval but is not published.
        // The next real child receipt therefore reports the same sticky InputGap
        // observed during native startup, rather than merely unfinished work.
        let mut context = chain.prepare_block_context(64, 0, 0, 0).unwrap();
        context.session_id ^= 1;
        let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
        let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
        assert!(
            !chain
                .process_bus_buffers_rt_block_with_context(64, &[input], &[output], context)
                .ready
        );
        chain.process_block_rt(64);
        wait();
        assert!(chain.has_input_gap());

        let mut runtime = PlaybackRuntime::new(graph, 256);
        let rt = runtime.take_rt_processor().unwrap();
        let publication = runtime.begin_publication(&project).unwrap();
        let candidate = compiler
            .compile_reusing(
                &project,
                &media,
                2,
                &runtime.publication_pool(&publication, &project),
            )
            .unwrap();
        let reason = runtime
            .prepare_graph_activation(&candidate, None)
            .err()
            .unwrap();
        assert_eq!(
            reason,
            ActivationDeferredReason::RecreateRequired,
            "a completed InputGap requires recovery, not another timed retry"
        );
        let error = crate::EngineServiceError::from(reason);
        assert!(matches!(
            error,
            crate::EngineServiceError::GraphActivationRecoveryRequired
        ));
        assert!(
            error
                .to_string()
                .contains("stop playback and save the project")
        );
        assert!(
            chain.prepare_block_context(64, 0, 0, 0).is_some(),
            "failed admission must reopen the original publisher"
        );
        assert_eq!(runtime.graph.current.get().generation(), 1);
        drop(publication);
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn block_size_admission_reuses_an_existing_capture_guard() {
        let (project, media) = project(0.0, 0.0, 0.5, false);
        let compiler = GraphCompiler::default().with_max_block_frames(128);
        let graph = compiler.compile(&project, &media, 1).unwrap();
        let mut runtime = PlaybackRuntime::new(graph, 256);
        let publication = runtime.begin_publication(&project).unwrap();
        let candidate = compiler
            .with_max_block_frames(64)
            .compile_reusing(
                &project,
                &media,
                2,
                &runtime.publication_pool(&publication, &project),
            )
            .unwrap();
        assert!(
            runtime
                .graph
                .current
                .get()
                .has_shared_sandbox_instances(&candidate)
        );
        let guard = PluginControlCaptureGuard::begin(&runtime.rt_metrics).unwrap();
        assert!(
            runtime
                .prepare_graph_activation(&candidate, Some(&guard))
                .unwrap()
                .is_none()
        );
        assert!(
            PluginControlCaptureGuard::begin(&runtime.rt_metrics).is_none(),
            "admission must keep the caller's capture freeze intact"
        );
        runtime.publish_reserved(publication, candidate);
        drop(guard);
        assert!(
            PluginControlCaptureGuard::begin(&runtime.rt_metrics).is_some(),
            "the caller releases the callback freeze after publication"
        );
        runtime.shutdown().unwrap();
    }

    fn runtime(project: &Project, media: &PlaybackMedia) -> PlaybackRuntime {
        let graph = GraphCompiler::new()
            .compile(project, media, 1)
            .expect("compile test project");
        PlaybackRuntime::new(graph, 32)
    }

    fn audio_only_project(project: &Project, track_gain: f64) -> Project {
        let track = &project.tracks()[0];
        Project::new(
            project.meta().clone(),
            vec![Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                Vec::new(),
                Vec::new(),
                TrackMixState {
                    volume: Db::new(track_gain).unwrap(),
                    ..TrackMixState::default()
                },
            )],
            project.mixer().clone(),
            project.pool().to_vec(),
        )
        .unwrap()
    }

    // Observation only: call between callbacks, with stopped transport. This uses
    // the actual hosted chain save_state path, bypassing Service pending fences.
    impl RtProcessor {
        pub(crate) fn g4_hosted_vendor_states_for_test(&self) -> Vec<(InstanceId, Vec<u8>)> {
            let captured = self.current.get().capture_hosted_plugin_states(None);
            assert!(captured.failed_instances.is_empty());
            captured.states
        }
    }

    fn g4_loop_offset63_case(overflow: bool) {
        let (with_plugin, _) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        // Distinct time-indexed channels expose a wrong source position as well
        // as a wrong event position. The callback wraps after physical frame 31.
        let source = |frame: usize| [0.125 + frame as f32 / 1024.0, -0.25 + frame as f32 / 2048.0];
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(MEDIA_ID));
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new((0..128).flat_map(source).collect::<Vec<_>>(), 2, 48_000)
                .unwrap(),
        )]);
        // Independent sample-domain oracle: the first half fades out toward
        // loop_end; the second half also fades in from the wrap. Track SetParam
        // is immediate (no mix ramp or effect parameter revision transition).
        let expected = |changed: bool| -> [f32; 128] {
            let mut output = [0.0; 128];
            for physical in 0..64 {
                let local = physical % 32;
                let fade_out = (32 - local) as f32 / 720.0;
                let fade = if physical < 32 {
                    fade_out
                } else {
                    fade_out.min(local as f32 / 720.0)
                };
                let gain = if changed && physical == 63 {
                    10.0_f32.powf(6.0 / 20.0)
                } else {
                    1.0
                };
                let stereo = source(local);
                for channel in 0..2 {
                    output[physical * 2 + channel] = stereo[channel] * gain * fade;
                }
            }
            output
        };
        let render = |change: bool| {
            let graph = GraphCompiler::new().compile(&base, &media, 1).unwrap();
            let mut runtime = PlaybackRuntime::new(graph, 1);
            let control = runtime.transport();
            assert!(control.set_loop(true, 0, 32));
            let mut rt = runtime.take_rt_processor().unwrap();
            if overflow {
                // Occupy the sole FIFO slot with an inert, valid event. The
                // offset63 gain event must therefore use an overflow mailbox.
                runtime
                    .event_sender()
                    .send(
                        64,
                        BlockEvent {
                            sample_offset: 0,
                            event: crate::RtEvent::SetParam {
                                track: base.tracks()[0].id(),
                                parameter: crate::RtTrackParameter::Pan,
                                value: 0.0,
                                write: None,
                            },
                        },
                    )
                    .unwrap();
                assert_eq!(runtime.event_sender().available_slots(), 0);
            }
            if change {
                runtime
                    .event_sender()
                    .send(
                        64,
                        BlockEvent {
                            sample_offset: 63,
                            event: crate::RtEvent::SetParam {
                                track: base.tracks()[0].id(),
                                parameter: crate::RtTrackParameter::GainDb,
                                value: 6.0,
                                write: None,
                            },
                        },
                    )
                    .unwrap();
            }
            let mut output = [0.0; 128];
            control.play();
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            drop(rt);
            runtime.shutdown().unwrap();
            output
        };
        let assert_samples = |got: &[f32; 128], want: &[f32; 128], label: &str| {
            for frame in 0..64 {
                for channel in 0..2 {
                    let i = frame * 2 + channel;
                    assert!(
                        (got[i] - want[i]).abs() < 1.0e-7,
                        "{label}: overflow={overflow}, physical={frame}, channel={channel}, got={}, expected={}",
                        got[i],
                        want[i]
                    );
                }
            }
        };
        assert_samples(&render(false), &expected(false), "oracle calibration");
        let got = render(true);
        // A failure at physical 33 (32 has zero loop fade) identifies premature
        // consumption at the second chunk, before the intended physical 63.
        assert_samples(&got, &expected(true), "offset63 must remain callback-local");
    }

    #[test]
    fn g4_runtime_loop_split_preserves_fifo_offset63() {
        g4_loop_offset63_case(false);
    }

    #[test]
    fn g4_runtime_loop_split_preserves_overflow_offset63() {
        g4_loop_offset63_case(true);
    }

    #[cfg(feature = "test-clap-lifecycle")]
    impl RtProcessor {
        pub(crate) fn g4_set_hosted_member_started_for_test(
            &self,
            instance: InstanceId,
            started: bool,
        ) -> bool {
            self.current
                .get()
                .test_set_hosted_member_started(instance, started)
        }

        pub(crate) fn g4_set_hosted_chain_busy_for_test(
            &self,
            instance: InstanceId,
            busy: bool,
        ) -> bool {
            self.current
                .get()
                .g4_test_set_hosted_chain_busy(instance, busy)
        }
    }

    fn audio_only_project_with_tempo(project: &Project, track_gain: f64, tempo: f64) -> Project {
        let track = &project.tracks()[0];
        let sample_rate = project.meta().sample_rate();
        let meta = ProjectMeta::with_meter_map(
            project.meta().schema_version(),
            project.meta().project_id(),
            sample_rate,
            TempoMap::constant(sample_rate, tempo).unwrap(),
            project.meta().meter_map().clone(),
        )
        .unwrap();
        Project::new(
            meta,
            vec![Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                Vec::new(),
                Vec::new(),
                TrackMixState {
                    volume: Db::new(track_gain).unwrap(),
                    ..TrackMixState::default()
                },
            )],
            project.mixer().clone(),
            project.pool().to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn try_publish_rejects_candidate_with_stale_lowered_track_identity_before_side_effects() {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        let track = &base.tracks()[0];
        let project = Project::new(
            base.meta().clone(),
            vec![Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                Vec::new(),
                Vec::new(),
                TrackMixState::default(),
            )],
            base.mixer().clone(),
            base.pool().to_vec(),
        )
        .unwrap();
        let initial = GraphCompiler::new()
            .compile(&project, &media, 7)
            .expect("compile initial graph");
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut processor = runtime.take_rt_processor().expect("RT processor");
        runtime.transport().play();
        let mut first_output = vec![0.0; 32];
        processor.process(&mut first_output);
        let active_generation = processor.active_generation_for_test();
        assert_eq!(active_generation, Some(7));

        let mut candidate = GraphCompiler::new()
            .compile(&project, &media, 8)
            .expect("compile candidate graph");
        let original_track = candidate
            .corrupt_lowered_track_identity_for_test()
            .expect("compiled candidate has lowered track node");
        let previous_sample_rate = runtime.rt_metrics.sample_rate.load(Ordering::Acquire);
        let previous_loop = (
            runtime.transport.loop_enabled(),
            runtime.transport.loop_start(),
            runtime.transport.loop_end(),
        );
        let previous_swaps = runtime.graph.graph_swaps;

        let result = runtime.try_publish(candidate);

        assert!(
            result.is_err(),
            "inconsistent lowered identity was published"
        );
        assert_eq!(runtime.graph.current.get().generation(), 7);
        assert_eq!(runtime.graph.graph_swaps, previous_swaps);
        assert_eq!(
            runtime.rt_metrics.sample_rate.load(Ordering::Acquire),
            previous_sample_rate
        );
        assert_eq!(
            (
                runtime.transport.loop_enabled(),
                runtime.transport.loop_start(),
                runtime.transport.loop_end()
            ),
            previous_loop
        );
        assert_eq!(processor.active_generation_for_test(), active_generation);
        let mut after_rejection = vec![0.0; 32];
        processor.process(&mut after_rejection);
        assert!(after_rejection.iter().any(|sample| *sample != 0.0));
        assert_eq!(processor.active_generation_for_test(), active_generation);
        assert_ne!(
            original_track,
            TrackId::from_uuid(uuid::Uuid::from_u128(0xdead))
        );
    }

    #[test]
    fn try_publish_rejects_candidate_with_schedule_that_differs_from_prepared_contract() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 11).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&project, &media, 12).unwrap();
        candidate.corrupt_prepared_schedule_for_test();

        assert!(runtime.try_publish(candidate).is_err());
        assert_eq!(runtime.graph.current.get().generation(), 11);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_rejects_candidate_with_changed_mix_after_preparation() {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        let initial = GraphCompiler::new().compile(&base, &media, 61).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut processor = runtime.take_rt_processor().expect("RT processor");
        runtime.transport().play();
        let mut before = vec![0.0; 32];
        processor.process(&mut before);
        let active_generation = processor.active_generation_for_test();
        assert_eq!(active_generation, Some(61));
        assert!(before.iter().any(|sample| *sample != 0.0));

        let candidate = GraphCompiler::new().compile(&base, &media, 62).unwrap();
        let changed_mix = audio_only_project(&base, -6.0);
        assert!(candidate.update_mix_parameters(&changed_mix));
        let result = runtime.try_publish(candidate);

        assert_eq!(result, Err(GraphCompileError::PreparedContractMismatch));
        assert_eq!(runtime.graph.current.get().generation(), 61);
        assert_eq!(runtime.graph.graph_swaps, 0);
        assert_eq!(processor.active_generation_for_test(), active_generation);
        assert!(runtime.transport().is_playing());
        let mut after = vec![0.0; 32];
        processor.process(&mut after);
        assert!(after.iter().any(|sample| *sample != 0.0));
        assert_eq!(processor.active_generation_for_test(), active_generation);
    }

    #[test]
    fn try_publish_rejects_candidate_after_builtin_preview_without_changing_generation() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 91).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let candidate = GraphCompiler::new().compile(&project, &media, 92).unwrap();
        let builtin = InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID));

        assert!(candidate.preview_effect_parameter(builtin, "mix", 0.3));
        assert_eq!(
            candidate.parameter_revision(),
            runtime.graph.current.get().parameter_revision()
        );
        assert_eq!(
            runtime.try_publish(candidate),
            Err(GraphCompileError::PreparedContractMismatch)
        );
        assert_eq!(runtime.graph.current.get().generation(), 91);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_rejects_candidate_with_changed_tempo_map_after_preparation() {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        let initial = GraphCompiler::new().compile(&base, &media, 71).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&base, &media, 72).unwrap();
        candidate.tempo_map = TempoMap::constant(base.meta().sample_rate(), 90.0).unwrap();

        let result = runtime.try_publish(candidate);

        assert_eq!(result, Err(GraphCompileError::PreparedContractMismatch));
        assert_eq!(runtime.graph.current.get().generation(), 71);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_accepts_unchanged_and_freshly_compiled_tempo_and_mix_candidates() {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        let initial = GraphCompiler::new().compile(&base, &media, 81).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);

        let unchanged = GraphCompiler::new().compile(&base, &media, 82).unwrap();
        runtime.try_publish(unchanged).unwrap();
        assert_eq!(runtime.graph.current.get().generation(), 82);

        let changed = audio_only_project_with_tempo(&base, -6.0, 90.0);
        let fresh = GraphCompiler::new().compile(&changed, &media, 83).unwrap();
        runtime.try_publish(fresh).unwrap();
        assert_eq!(runtime.graph.current.get().generation(), 83);
        assert_eq!(runtime.graph.graph_swaps, 2);
    }

    #[test]
    fn try_publish_rejects_candidate_with_generation_outside_prepared_contract() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 31).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&project, &media, 32).unwrap();
        candidate.corrupt_generation_for_test();

        assert!(runtime.try_publish(candidate).is_err());
        assert_eq!(runtime.graph.current.get().generation(), 31);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_rejects_candidate_with_latency_mapping_outside_prepared_contract() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 41).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&project, &media, 42).unwrap();
        candidate.corrupt_latency_contract_for_test();

        assert!(runtime.try_publish(candidate).is_err());
        assert_eq!(runtime.graph.current.get().generation(), 41);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_rejects_mutated_semantic_snapshot_and_keeps_active_audio() {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        let base = audio_only_project(&with_plugin, 0.0);
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x71_010));
        let mut tracks = base.tracks().to_vec();
        tracks.push(Track::new(master_id, TrackKind::Master, "Master"));
        let project = Project::new(
            base.meta().clone(),
            tracks,
            MixerState::new(Some(master_id)),
            base.pool().to_vec(),
        )
        .unwrap();
        let initial = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 101)
            .unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut processor = runtime.take_rt_processor().expect("RT processor");
        runtime.transport().play();
        let mut before = vec![0.0; 32];
        processor.process(&mut before);
        assert!(before.iter().any(|sample| *sample != 0.0));

        let mut candidate = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 102)
            .unwrap();
        candidate.corrupt_semantic_latency_snapshot_for_test();

        assert_eq!(
            runtime.try_publish(candidate),
            Err(GraphCompileError::PreparedContractMismatch)
        );
        assert_eq!(runtime.graph.current.get().generation(), 101);
        assert_eq!(runtime.graph.graph_swaps, 0);
        let mut after = vec![0.0; 32];
        processor.process(&mut after);
        assert!(after.iter().any(|sample| *sample != 0.0));
        assert_eq!(processor.active_generation_for_test(), Some(101));
    }

    #[test]
    fn try_publish_rejects_candidate_with_event_mapping_outside_prepared_contract() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 51).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&project, &media, 52).unwrap();
        candidate.corrupt_event_mapping_contract_for_test();

        assert!(runtime.try_publish(candidate).is_err());
        assert_eq!(runtime.graph.current.get().generation(), 51);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn try_publish_rejects_candidate_with_scratch_dimensions_outside_prepared_contract() {
        let (project, media) = project(0.0, 0.0, 0.0, false);
        let initial = GraphCompiler::new().compile(&project, &media, 21).unwrap();
        let mut runtime = PlaybackRuntime::new(initial, 32);
        let mut candidate = GraphCompiler::new().compile(&project, &media, 22).unwrap();
        candidate.corrupt_scratch_dimensions_for_test();

        assert!(runtime.try_publish(candidate).is_err());
        assert_eq!(runtime.graph.current.get().generation(), 21);
        assert_eq!(runtime.graph.graph_swaps, 0);
    }

    #[test]
    fn static_plugin_descriptors_keep_arc_across_mix_and_value_writes() {
        let (base, media) = project(0.0, 0.0, 0.0, false);
        let mut runtime = runtime(&base, &media);
        let initial = runtime.graph.plugin_parameters();
        let foreign = InstanceId::from_uuid(uuid::Uuid::from_u128(FOREIGN_ID));
        assert!(initial.contains_key(&foreign));

        let (mix_changed, _) = project(-3.0, -2.0, 0.0, false);
        assert!(runtime.update_mix_parameters(&mix_changed));
        let after_mix = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_mix));

        assert!(runtime.update_mix_parameters(&base));
        let after_mix_undo = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_mix_undo));
        assert!(runtime.update_mix_parameters(&mix_changed));
        let after_mix_redo = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_mix_redo));

        assert!(runtime.update_effect_parameters(&[(foreign, "vst3:0".into(), 0.75,)]));
        let after_effect_write = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_effect_write));

        let revision = runtime.graph.current.get().parameter_revision();
        let reverb = InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID));
        assert!(runtime.preview_effect_parameter(reverb, "mix", 0.3));
        assert_eq!(runtime.graph.current.get().parameter_revision(), revision);
        let after_preview = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_preview));

        let mut rt = runtime.take_rt_processor().expect("RT processor");
        runtime
            .event_sender()
            .send(
                128,
                BlockEvent {
                    sample_offset: 0,
                    event: crate::RtEvent::SetPluginParam {
                        instance: foreign,
                        parameter: crate::event::RtPluginParameter::Vst3ParamId(0),
                        value: 0.25,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
        rt.process(&mut [0.0_f32; 256]);
        let after_rt_write = runtime.graph.plugin_parameters();
        assert!(Arc::ptr_eq(&initial, &after_rt_write));
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn stop_release_survives_pdc_failure_early_return() {
        let (base, _) = project(0.0, 0.0, 0.0, false);
        let len = BeatTick::new(TICKS_PER_QUARTER * 32).unwrap();
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(CLIP_ID)),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical { len },
            ClipContent::Midi(MidiClipContent {
                notes: vec![Note {
                    channel: 0,
                    start: BeatTick::ZERO,
                    len,
                    key: 60,
                    velocity: 110,
                }],
                events: vec![MidiEvent {
                    channel: 0,
                    at: BeatTick::ZERO,
                    kind: MidiEventKind::ControlChange {
                        controller: 64,
                        value: 127,
                    },
                }],
                local_start: BeatTick::ZERO,
                local_len: len,
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let mut synth = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "Synth",
            0,
        );
        synth.set_param("release_ms".into(), 1.0);
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(TRACK_ID)),
            TrackKind::Midi,
            "MIDI",
            vec![clip],
            vec![synth],
            Vec::new(),
            TrackMixState::default(),
        );
        let base = Project::new(
            base.meta().clone(),
            vec![track],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        let media = PlaybackMedia::new();
        let mut runtime = runtime(&base, &media);
        let control = runtime.transport();
        let mut rt = runtime.take_rt_processor().unwrap();
        let mut output = [0.0_f32; 256];
        control.play();
        rt.process(&mut output);
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-3));
        control.set_note_chase_enabled(false);
        let graph = runtime.graph.current.get();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID));
        assert!(graph.inject_reported_latency_for_test(instance, 131_072));
        control.stop();
        rt.process(&mut output);
        control.play();
        assert!(!graph.inject_reported_latency_for_test(instance, 0));
        drop(graph);
        for _ in 0..400 {
            rt.process(&mut output);
        }
        assert!(
            output.iter().all(|sample| sample.abs() < 1.0e-5),
            "held timeline note must release after PDC recovers"
        );
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn timeline_epoch_tracks_seek_stop_edges_and_loop_wraps_not_normal_blocks() {
        let (base, media) = project(0.0, 0.0, 0.0, false);
        let mut runtime = runtime(&base, &media);
        let control = runtime.transport();
        let mut rt = runtime.take_rt_processor().unwrap();
        let mut output = [0.0_f32; 256];
        control.play();
        rt.process(&mut output);
        let initial = rt.timeline_epoch;
        rt.process(&mut output);
        assert_eq!(rt.timeline_epoch, initial);
        control.seek(0);
        rt.process(&mut output);
        assert_eq!(rt.timeline_epoch, initial + 1);
        control.stop();
        control.play();
        rt.process(&mut output);
        assert_eq!(rt.timeline_epoch, initial + 2);
        control.set_loop(true, 0, 128);
        control.seek(0);
        rt.process(&mut output);
        assert_eq!(rt.timeline_epoch, initial + 4);
        rt.process(&mut output);
        assert_eq!(rt.timeline_epoch, initial + 5);
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn publishing_a_new_graph_rebuilds_static_plugin_descriptors() {
        let (base, media) = project(0.0, 0.0, 0.0, false);
        let (expanded, expanded_media) = project(0.0, 0.0, 0.0, true);
        let mut runtime = runtime(&base, &media);
        let before = runtime.graph.plugin_parameters();
        assert_eq!(before.len(), 1);

        let graph = GraphCompiler::new()
            .compile(&expanded, &expanded_media, 2)
            .expect("compile expanded project");
        runtime.graph.publish(graph);
        let after = runtime.graph.plugin_parameters();
        let extra = InstanceId::from_uuid(uuid::Uuid::from_u128(EXTRA_FOREIGN_ID));
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(after.contains_key(&extra));
        assert!(
            !before.contains_key(&extra),
            "retained maps remain immutable"
        );
        runtime.shutdown().unwrap();
    }

    #[test]
    fn live_capture_refuses_play_or_recording_without_stopping_transport() {
        let (project, media) = project(0.0, 0.0, 0.0, true);
        let runtime = runtime(&project, &media);
        let foreign = InstanceId::from_uuid(uuid::Uuid::from_u128(FOREIGN_ID));
        let extra = InstanceId::from_uuid(uuid::Uuid::from_u128(EXTRA_FOREIGN_ID));

        let active_capture = runtime
            .transport
            .begin_plugin_state_capture()
            .expect("capture guard");
        let refused = runtime.capture_external_plugin_states(&project);
        assert!(refused.states.is_empty());
        assert_eq!(refused.failed_instances, vec![foreign, extra]);
        assert!(!runtime.transport.is_playing());
        drop(active_capture);

        assert!(runtime.transport.play());
        let refused_while_playing = runtime.capture_external_plugin_states(&project);
        assert!(refused_while_playing.states.is_empty());
        assert_eq!(refused_while_playing.failed_instances, vec![foreign, extra]);
        assert!(runtime.transport.is_playing());

        runtime.transport.stop();
        let recording = runtime
            .transport
            .begin_recording()
            .expect("recording guard");
        let refused_while_recording = runtime.capture_external_plugin_states(&project);
        assert!(refused_while_recording.states.is_empty());
        assert_eq!(
            refused_while_recording.failed_instances,
            vec![foreign, extra]
        );
        assert!(runtime.transport.is_recording());
        drop(recording);
        runtime.shutdown().unwrap();
    }

    /// Audio-only project and media; 16-frame blocks stay inside the 128-frame clip.
    fn reservation_project() -> (Project, PlaybackMedia) {
        let (with_plugin, media) = project(0.0, 0.0, 0.0, false);
        (audio_only_project(&with_plugin, 0.0), media)
    }

    /// The same audio with a Master track, compiled as a semantic graph.
    fn reservation_semantic_project() -> (Project, PlaybackMedia) {
        let (base, media) = reservation_project();
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x71_020));
        let mut tracks = base.tracks().to_vec();
        tracks.push(Track::new(master_id, TrackKind::Master, "Master"));
        let project = Project::new(
            base.meta().clone(),
            tracks,
            MixerState::new(Some(master_id)),
            base.pool().to_vec(),
        )
        .unwrap();
        (project, media)
    }

    fn reservation_graph(
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
    ) -> CompiledGraph {
        GraphCompiler::new()
            .compile(project, media, generation)
            .unwrap()
    }

    fn reservation_block(rt: &mut RtProcessor) -> Vec<f32> {
        let mut output = vec![0.0; 32];
        rt.process(&mut output);
        output
    }

    #[test]
    fn reservation_keeps_old_active_rendering_and_defers_adoption() {
        let (project, media) = reservation_project();
        // Independent oracle: the same graph rendering two blocks with no publication.
        let mut reference = PlaybackRuntime::new(reservation_graph(&project, &media, 201), 32);
        let mut reference_rt = reference.take_rt_processor().unwrap();
        reference.transport().play();
        reservation_block(&mut reference_rt);
        let expected = reservation_block(&mut reference_rt);
        assert!(expected.iter().any(|sample| *sample != 0.0));

        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 201), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(201));
        runtime
            .try_publish(reservation_graph(&project, &media, 202))
            .unwrap();
        assert_eq!(runtime.retained_generation_for_test(), Some(201));

        let publication = runtime.begin_publication(&project).unwrap();
        assert!(!publication.uses_retained_program_for_test());
        let held = reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(201));
        assert_eq!(held, expected, "the old active graph renders normally");

        drop(publication);
        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(202));
        assert_eq!(runtime.retained_generation_for_test(), Some(201));
        runtime.collect_retired();
        assert_eq!(runtime.retained_generation_for_test(), None);
        drop((rt, reference_rt));
        runtime.shutdown().unwrap();
        reference.shutdown().unwrap();
    }

    #[test]
    fn reservation_nested_and_failed_publications_release_without_side_effects() {
        let (project, media) = reservation_project();
        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 211), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();

        let first = runtime.begin_publication(&project).unwrap();
        assert_eq!(
            runtime.begin_publication(&project).err(),
            Some(GraphPublicationConflict)
        );
        // Nothing was adopted yet: the first callback stays silent instead of adopting.
        let silent = reservation_block(&mut rt);
        assert!(silent.iter().all(|sample| *sample == 0.0));
        assert_eq!(rt.active_generation_for_test(), None);
        drop(first);
        assert_eq!(runtime.graph.graph_swaps, 0);
        assert_eq!(runtime.graph.current.get().generation(), 211);

        let audible = reservation_block(&mut rt);
        assert!(audible.iter().any(|sample| *sample != 0.0));
        assert_eq!(rt.active_generation_for_test(), Some(211));

        let publication = runtime.begin_publication(&project).unwrap();
        let mut candidate = reservation_graph(&project, &media, 212);
        candidate.corrupt_generation_for_test();
        assert!(
            runtime
                .try_publish_reserved(publication, candidate)
                .is_err()
        );
        assert_eq!(runtime.graph.graph_swaps, 0);
        assert_eq!(runtime.retained_generation_for_test(), None);
        // The early return released adoption: a new reservation is granted at once.
        drop(runtime.begin_publication(&project).unwrap());
        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(211));
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn reservation_retains_actual_across_unadopted_publications() {
        let (project, media) = reservation_project();
        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 301), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        reservation_block(&mut rt);
        for generation in 302..=304 {
            runtime
                .try_publish(reservation_graph(&project, &media, generation))
                .unwrap();
            assert_eq!(runtime.retained_generation_for_test(), Some(301));
        }
        // 302 and 303 were never rendered; only the actual graph stays retained.
        let metrics = runtime.metrics();
        assert_eq!(metrics.graph_swaps, 3);
        assert_eq!(metrics.graphs_retired, 2);

        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(304));
        runtime.collect_retired();
        assert_eq!(runtime.retained_generation_for_test(), None);
        assert_eq!(runtime.metrics().graphs_retired, 3);
        drop(rt);
        let final_metrics = runtime.shutdown().unwrap();
        assert_eq!(final_metrics.graphs_retired, 4);
    }

    #[test]
    fn reservation_rebinds_retained_when_the_actual_graph_changes() {
        let (project, media) = reservation_project();
        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 401), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        reservation_block(&mut rt);
        runtime
            .try_publish(reservation_graph(&project, &media, 402))
            .unwrap();
        assert_eq!(runtime.retained_generation_for_test(), Some(401));
        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(402));

        runtime
            .try_publish(reservation_graph(&project, &media, 403))
            .unwrap();
        assert_eq!(runtime.retained_generation_for_test(), Some(402));
        assert_eq!(runtime.metrics().graphs_retired, 1, "401 was reclaimed");
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn reservation_before_first_callback_uses_the_published_graph() {
        let (project, media) = reservation_project();
        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 501), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        runtime
            .try_publish(reservation_graph(&project, &media, 502))
            .unwrap();
        assert_eq!(runtime.retained_generation_for_test(), None);
        let publication = runtime.begin_publication(&project).unwrap();
        assert!(!publication.uses_retained_program_for_test());
        drop(publication);
        let audible = reservation_block(&mut rt);
        assert!(audible.iter().any(|sample| *sample != 0.0));
        assert_eq!(rt.active_generation_for_test(), Some(502));
        drop(rt);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn reservation_detach_releases_retained_before_shutdown() {
        let (project, media) = reservation_project();
        let mut runtime = PlaybackRuntime::new(reservation_graph(&project, &media, 601), 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        reservation_block(&mut rt);
        runtime
            .try_publish(reservation_graph(&project, &media, 602))
            .unwrap();
        assert_eq!(runtime.retained_generation_for_test(), Some(601));
        drop(rt);
        assert_eq!(runtime.rt_metrics.actual_graph(), None);
        runtime.collect_retired();
        assert_eq!(runtime.retained_generation_for_test(), None);
        assert_eq!(runtime.metrics().graphs_retired, 1);
        let metrics = runtime.shutdown().unwrap();
        assert_eq!(metrics.graph_swaps, 1);
        assert_eq!(metrics.graphs_retired, 2);
    }

    #[test]
    fn reservation_in_place_write_invalidates_retained_program() {
        let (project, media) = reservation_semantic_project();
        let compiler = GraphCompiler::new().with_strict_supported_profile();
        let graph = |generation| compiler.compile(&project, &media, generation).unwrap();
        let first = graph(701);
        assert!(first.describes_processors_by_program());
        let mut runtime = PlaybackRuntime::new(first, 32);
        let mut rt = runtime.take_rt_processor().unwrap();
        runtime.transport().play();
        reservation_block(&mut rt);

        let publication = runtime.begin_publication(&project).unwrap();
        assert!(!publication.uses_retained_program_for_test());
        runtime.publish_reserved(publication, graph(702));
        assert_eq!(runtime.retained_generation_for_test(), Some(701));
        let publication = runtime.begin_publication(&project).unwrap();
        assert!(publication.uses_retained_program_for_test());
        drop(publication);

        // Any in-place processor write may reach processors shared with the retained
        // graph, even when the published graph refuses it.
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(BUILTIN_ID));
        runtime.update_effect_parameters(&[(instance, "mix".into(), 0.3)]);
        let publication = runtime.begin_publication(&project).unwrap();
        assert!(!publication.uses_retained_program_for_test());
        drop(publication);
        // Writing nothing afterwards never restores eligibility.
        runtime.update_effect_parameters(&[]);
        let publication = runtime.begin_publication(&project).unwrap();
        assert!(!publication.uses_retained_program_for_test());
        drop(publication);

        // A newly displaced actual graph gets a fresh committed description.
        reservation_block(&mut rt);
        assert_eq!(rt.active_generation_for_test(), Some(702));
        let publication = runtime.begin_publication(&project).unwrap();
        runtime.publish_reserved(publication, graph(703));
        assert_eq!(runtime.retained_generation_for_test(), Some(702));
        let publication = runtime.begin_publication(&project).unwrap();
        assert!(publication.uses_retained_program_for_test());
        drop(publication);
        drop(rt);
        runtime.shutdown().unwrap();
    }
}
