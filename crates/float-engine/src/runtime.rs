//! v3.2 §2 SharedCell graph publication, deferred retirement, and RT processing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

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

struct GraphRuntime {
    collector: Option<Collector>,
    handle: Option<Handle>,
    current: Arc<SharedCell<CompiledGraph>>,
    retire_plans: Vec<RetirePlan>,
    graph_swaps: u64,
    graphs_retired: u64,
    /// Static parameter descriptors of the published graph. The map is built once per
    /// publication and shared by every snapshot instead of deep-cloning names and units.
    plugin_parameters_cache: std::sync::Mutex<Option<Arc<PluginParameterMap>>>,
}

struct RtMetricsProbe {
    processed_blocks: AtomicU64,
    callback_active: AtomicBool,
    callback_timing: CallbackTimingProbe,
    worker_xrun_count: AtomicU64,
    sample_rate: AtomicU64,
}

impl RtMetricsProbe {
    fn new(sample_rate: u32) -> Self {
        Self {
            processed_blocks: AtomicU64::new(0),
            callback_active: AtomicBool::new(false),
            callback_timing: CallbackTimingProbe::new(),
            worker_xrun_count: AtomicU64::new(0),
            sample_rate: AtomicU64::new(u64::from(sample_rate)),
        }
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
            collector: Some(collector),
            handle: Some(handle),
            current: Arc::new(SharedCell::new(initial)),
            retire_plans: Vec::new(),
            graph_swaps: 0,
            graphs_retired: 0,
            plugin_parameters_cache: std::sync::Mutex::new(None),
        }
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
        self.current.get().update_parameters(project)
    }

    fn can_update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.current.get().can_update_mix_parameters(project)
    }

    fn update_mix_parameters(&self, project: &float_core::Project) -> bool {
        self.current.get().update_mix_parameters(project)
    }

    fn update_effect_parameters(&self, updates: &[(InstanceId, String, f64)]) -> bool {
        self.current.get().update_effect_parameters(updates)
    }

    fn set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        self.current.get().set_effect_enabled(updates)
    }

    fn collect(&mut self) {
        self.collector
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
        } = self;
        let cell = Arc::try_unwrap(current).map_err(|_| RuntimeShutdownError::RtStillAttached)?;
        let final_graph = cell.into_inner();
        let final_plan = RetirePlan {
            drop_audit: final_graph.drop_audit(),
        };
        drop(final_graph);
        retire_plans.push(final_plan);

        let collector_ref = collector.as_mut().expect("runtime collector must exist");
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
        let mut collector = collector.take().expect("runtime collector must exist");
        collector.collect();
        if collector.alloc_count() != 0 || collector.try_cleanup().is_err() {
            return Err(RuntimeShutdownError::CollectorNotEmpty);
        }
        Ok((graph_swaps, graphs_retired))
    }
}

/// Service-owned Phase 0 runtime connecting graph publication, transport, and events.
pub struct PlaybackRuntime {
    graph: GraphRuntime,
    transport: TransportControl,
    rt_transport: Arc<TransportState>,
    event_sender: RtEventSender,
    event_receiver: Option<RtEventReceiver>,
    output_tap: crate::OutputTap,
    output_tap_sink: Option<crate::OutputTapSink>,
    rt_metrics: Arc<RtMetricsProbe>,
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
            event_receiver: Some(event_receiver),
            output_tap,
            output_tap_sink: Some(output_tap_sink),
            rt_metrics: Arc::new(RtMetricsProbe::new(sample_rate)),
        }
    }

    /// Returns the non-RT handle of the master output tap used for capture and verification.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.output_tap.clone()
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
        let output_tap = self.output_tap_sink.take();
        self.event_receiver.take().map(|events| RtProcessor {
            current: Arc::clone(&self.graph.current),
            active_graph: None,
            transport: Arc::clone(&self.rt_transport),
            events,
            output_tap,
            processed_blocks: 0,
            rt_metrics: Arc::clone(&self.rt_metrics),
            worker_pool: None,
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
            active_stop_epoch: 0,
            timeline_epoch: 0,
        })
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
            RtProcessor {
                current,
                active_graph: None,
                transport: Arc::clone(&self.rt_transport),
                events,
                output_tap,
                processed_blocks: 0,
                rt_metrics: Arc::clone(&self.rt_metrics),
                worker_pool,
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
                active_stop_epoch: 0,
                timeline_epoch: 0,
            }
        })
    }

    /// Publishes a Service-compiled graph and attempts deferred reclamation.
    pub fn publish(&mut self, mut graph: CompiledGraph) {
        graph.inherit_master_meter(&self.graph.current.get());
        let loop_region = graph.loop_region;
        self.rt_metrics
            .sample_rate
            .store(u64::from(graph.sample_rate), Ordering::Release);
        self.transport.set_loop(
            loop_region.enabled(),
            loop_region.start(),
            loop_region.end(),
        );
        self.graph.publish(graph);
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
        self.graph.collect();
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
        self.graph.current.get().native_plugin_editor(instance)
    }

    /// Captures live external plug-in states while holding stopped transport.
    /// If play or recording owns transport, returns all external instances as
    /// failed without changing transport or contacting plug-in workers.
    pub(crate) fn capture_external_plugin_states(
        &self,
        project: &Project,
    ) -> crate::graph::ExternalPluginStateCapture {
        let Some(_capture_guard) = self.transport.begin_plugin_state_capture() else {
            let failed_instances = project
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .filter(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
                .map(|effect| effect.id())
                .collect();
            return crate::graph::ExternalPluginStateCapture {
                states: Vec::new(),
                failed_instances,
                sandbox_boundaries: Vec::new(),
            };
        };
        while self.rt_metrics.callback_active.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // A committed parameter may still exist only in the FIFO or overflow
        // mailbox. Keep its durable override until the real callback applies it;
        // an older vendor snapshot must not clear that override during Save.
        if !self.event_sender.is_empty() {
            return crate::graph::ExternalPluginStateCapture {
                states: Vec::new(),
                failed_instances: self.live_external_instances(),
                sandbox_boundaries: Vec::new(),
            };
        }
        self.graph.current.get().capture_external_plugin_states()
    }

    pub(crate) fn live_external_instances(&self) -> Vec<InstanceId> {
        self.graph.current.get().live_external_instances()
    }

    pub(crate) fn capture_plugin_states_for_edit(
        &self,
        instances: &[InstanceId],
    ) -> Option<(
        crate::transport::PluginStateCaptureGuard,
        crate::graph::ExternalPluginStateCapture,
    )> {
        let guard = self.transport.begin_plugin_state_capture()?;
        while self.rt_metrics.callback_active.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // Snapshotting before committed control events reach the processor would
        // clear their overrides with an older blob. Retry after the callback drains.
        if !self.event_sender.is_empty() {
            return None;
        }
        let captured = self
            .graph
            .current
            .get()
            .capture_external_plugin_states_matching(Some(instances));
        Some((guard, captured))
    }

    pub(crate) fn sandbox_capture_targets(
        &self,
        project: &float_core::Project,
    ) -> Vec<crate::plugin_capture::SandboxCaptureTarget> {
        self.graph.current.get().sandbox_capture_targets(project)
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
    ) -> crate::graph::ExternalPluginStateCapture {
        while self.rt_metrics.callback_active.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        // Recheck at async sandbox completion: edits may have queued CLAP
        // writes while the worker was acquiring the other processors' state.
        if !self.event_sender.is_empty() {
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
        self.graph.current.get().capture_hosted_plugin_states()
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
}

#[derive(Clone, Copy, Default)]
struct OutputTransition {
    from: [f32; 2],
    remaining: u32,
    total: u32,
    last: [f32; 2],
    initialized: bool,
}

/// RT-owned processor. Only this type reads `SharedCell` and consumes block events.
pub struct RtProcessor {
    current: Arc<SharedCell<CompiledGraph>>,
    active_graph: Option<Shared<CompiledGraph>>,
    transport: Arc<TransportState>,
    events: RtEventReceiver,
    /// Master output tap; `None` only if a runtime detached two processors (impossible).
    output_tap: Option<crate::OutputTapSink>,
    processed_blocks: u64,
    rt_metrics: Arc<RtMetricsProbe>,
    worker_pool: Option<DeadlineWorkerPool>,
    active_clicks: [ActiveClick; 4],
    loop_ramp_in_remaining: u32,
    transition: OutputTransition,
    active_parameter_revision: u64,
    active_seek_epoch: u64,
    active_stop_epoch: u64,
    timeline_epoch: u64,
}

impl RtProcessor {
    /// Processes one interleaved stereo callback without allocation, locking, or I/O.
    ///
    /// Every exit path, including the silent early returns, feeds the master output tap so
    /// a capture is an exact copy of what the backend received.
    pub fn process(&mut self, output: &mut [f32]) {
        let callback_metrics = Arc::clone(&self.rt_metrics);
        callback_metrics
            .callback_active
            .store(true, Ordering::Release);
        struct CallbackGuard<'a>(&'a AtomicBool);
        impl Drop for CallbackGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _callback_guard = CallbackGuard(&callback_metrics.callback_active);
        let started = Instant::now();
        self.process_untapped(output);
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

    fn process_untapped(&mut self, output: &mut [f32]) {
        if !output.len().is_multiple_of(2) {
            output.fill(0.0);
            return;
        }
        let playing = self.transport.playing();
        let recording = self.transport.recording();
        let mut position = self.transport.position();
        let initial_position = position;
        let seek_epoch = self.transport.seek_epoch();
        let stop_epoch = self.transport.stop_epoch();
        let stop_changed = stop_epoch != self.active_stop_epoch;
        if stop_changed {
            self.active_stop_epoch = stop_epoch;
        }
        let seek_changed = seek_epoch != self.active_seek_epoch;
        if seek_changed || stop_changed {
            self.timeline_epoch = self.timeline_epoch.wrapping_add(1);
        }
        if seek_changed {
            self.transition.remaining = 0;
            self.transition.initialized = false;
            self.active_seek_epoch = seek_epoch;
        }
        let loop_enabled = self.transport.loop_enabled();
        let loop_start = self.transport.loop_start();
        let loop_end = self.transport.loop_end();

        let published = self.current.get();
        let changed = self
            .active_graph
            .as_ref()
            .is_none_or(|active| active.generation() != published.generation());
        if changed {
            if let Some(active) = self.active_graph.take() {
                active.stop_processing();
                drop(active);
            }
            published.start_processing();
            self.active_parameter_revision = published.parameter_revision();
            self.active_graph = Some(published);
        } else {
            drop(published);
        }
        let active = self
            .active_graph
            .as_ref()
            .expect("active graph was just installed");
        active.set_note_chase_enabled(self.transport.note_chase_enabled());
        // Stopped is not silent. The timeline contributes nothing, but the graph
        // still runs so an auditioned pad, a live note and a ringing tail are
        // heard, and so a preview gesture is audible with the transport parked.
        active.set_timeline_idle(!playing);
        if stop_changed {
            active.request_timeline_stop_release();
        }
        if !playing {
            active.render_block(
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
                },
            );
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
                let rendered_by_workers = self.worker_pool.as_mut().is_some_and(|pool| {
                    self.events.peek().is_none() && pool.try_render(active, position, chunk_output)
                });
                if !rendered_by_workers {
                    active.render_block(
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
                        },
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

                            let buffer = if grid_line.is_bar() {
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
                                    chunk_output[f * 2] += l_val * volume;
                                    chunk_output[f * 2 + 1] += r_val * volume;
                                    slot.offset += 1;
                                } else {
                                    slot.buffer = None;
                                }
                            }
                        }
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

        self.transport
            .advance_if_unchanged(initial_position, position);
        self.processed_blocks = self.processed_blocks.saturating_add(1);
        self.rt_metrics
            .processed_blocks
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Returns the number of callbacks processed while transport was playing.
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// Returns worker-pool deadline misses observed by this RT processor.
    pub fn xrun_count(&self) -> u64 {
        self.worker_pool
            .as_ref()
            .map_or(0, DeadlineWorkerPool::xrun_count)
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
        if let Some(active) = self.active_graph.take() {
            active.stop_processing();
        }
    }
}

#[cfg(test)]
mod plugin_parameter_cache_tests {
    use super::*;
    use crate::{AutomationWrite, BlockEvent, GraphCompiler, PlaybackMedia};
    use float_core::{
        AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
        ClipPlacement, Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode,
        MixerState, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
        TICKS_PER_QUARTER, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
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

    fn runtime(project: &Project, media: &PlaybackMedia) -> PlaybackRuntime {
        let graph = GraphCompiler::new()
            .compile(project, media, 1)
            .expect("compile test project");
        PlaybackRuntime::new(graph, 32)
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
}
