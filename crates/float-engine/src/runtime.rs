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
    PluginHealthSnapshot, RtCallback, TransportControl, TransportRenderContext, WorkerPoolConfig,
};
use float_core::{BeatTick, InstanceId, Project, SampleTime, TrackId};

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
        }
    }

    fn publish(&mut self, graph: CompiledGraph) {
        let handle = self.handle.as_ref().expect("runtime handle must exist");
        let graph = Shared::new(handle, graph);
        let retired = self.current.replace(graph);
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

    fn plugin_parameters(
        &self,
    ) -> std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>
    {
        let graph = self.current.get();
        graph.plugin_parameters()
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

    fn trigger_instrument_note(&self, instance: InstanceId, note: u8, velocity: u8) -> bool {
        self.current
            .get()
            .trigger_instrument_note(instance, note, velocity)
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
    pub fn plugin_parameters(
        &self,
    ) -> std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>
    {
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

    /// Stops transport, waits for the one RT callback to leave the graph, and
    /// captures live external plug-in states on the Service thread.
    pub(crate) fn capture_external_plugin_states(
        &self,
    ) -> Result<Vec<(InstanceId, Vec<u8>)>, crate::GraphCompileError> {
        let was_playing = self.transport.is_playing();
        self.transport.stop();
        while self.rt_metrics.callback_active.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let result = self.graph.current.get().capture_external_plugin_states();
        if was_playing {
            self.transport.play();
        }
        result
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

    /// Plays one note on a built-in instrument for audition.
    pub fn trigger_instrument_note(&self, instance: InstanceId, note: u8, velocity: u8) -> bool {
        self.graph.trigger_instrument_note(instance, note, velocity)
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
        let mut position = self.transport.position();
        let seek_epoch = self.transport.seek_epoch();
        let seek_changed = seek_epoch != self.active_seek_epoch;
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
        if !playing {
            active.render_block(
                position,
                output,
                &mut self.events,
                TransportRenderContext {
                    playing: false,
                    loop_enabled,
                    loop_start,
                    loop_end,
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
                            loop_enabled,
                            loop_start,
                            loop_end,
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

        self.transport.advance_to(position);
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
