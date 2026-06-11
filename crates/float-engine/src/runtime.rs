//! v3.2 §2 SharedCell graph publication, deferred retirement, and RT processing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use basedrop::{Collector, Handle, Shared, SharedCell};
use thiserror::Error;

use crate::event::{RtEventReceiver, RtEventSender, event_queue};
use crate::transport::{TransportState, transport_pair};
use crate::{CompiledGraph, RtCallback, TransportControl};

/// Runtime graph retirement and callback counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeMetrics {
    /// Number of graph replacements published.
    pub graph_swaps: u64,
    /// Number of old graphs reclaimed by the Service-owned Collector.
    pub graphs_retired: u64,
    /// Number of processed RT blocks.
    pub processed_blocks: u64,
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
}

impl PlaybackRuntime {
    /// Creates a runtime around one already compiled initial graph.
    pub fn new(initial: CompiledGraph, event_capacity: usize) -> Self {
        let (transport, rt_transport) = transport_pair();
        let (event_sender, event_receiver) = event_queue(event_capacity);
        Self {
            graph: GraphRuntime::new(initial),
            transport,
            rt_transport,
            event_sender,
            event_receiver: Some(event_receiver),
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

    /// Moves the single RT processor into an audio backend callback.
    pub fn take_rt_processor(&mut self) -> Option<RtProcessor> {
        self.event_receiver.take().map(|events| RtProcessor {
            current: Arc::clone(&self.graph.current),
            transport: Arc::clone(&self.rt_transport),
            events,
            processed_blocks: 0,
        })
    }

    /// Publishes a Service-compiled graph and attempts deferred reclamation.
    pub fn publish(&mut self, graph: CompiledGraph) {
        self.graph.publish(graph);
    }

    /// Runs the Service-owned basedrop Collector and completes ready retire plans.
    pub fn collect_retired(&mut self) {
        self.graph.collect();
    }

    /// Returns Service-side graph counters. RT block count is owned by `RtProcessor`.
    pub fn metrics(&self) -> RuntimeMetrics {
        RuntimeMetrics {
            graph_swaps: self.graph.graph_swaps,
            graphs_retired: self.graph.graphs_retired,
            processed_blocks: 0,
        }
    }

    /// Performs v3.2 §2 ordered final retirement after the backend stream is dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, RuntimeShutdownError> {
        let (graph_swaps, graphs_retired) = self.graph.shutdown()?;
        Ok(RuntimeMetrics {
            graph_swaps,
            graphs_retired,
            processed_blocks: 0,
        })
    }
}

/// RT-owned processor. Only this type reads `SharedCell` and consumes block events.
pub struct RtProcessor {
    current: Arc<SharedCell<CompiledGraph>>,
    transport: Arc<TransportState>,
    events: RtEventReceiver,
    processed_blocks: u64,
}

impl RtProcessor {
    /// Processes one interleaved stereo callback without allocation, locking, or I/O.
    pub fn process(&mut self, output: &mut [f32]) {
        if output.len() % 2 != 0 {
            output.fill(0.0);
            return;
        }
        if !self.transport.playing() {
            output.fill(0.0);
            return;
        }
        let position = self.transport.position();
        let graph = self.current.get();
        graph.render_block(position, output, &mut self.events);
        drop(graph);
        let frames = (output.len() / 2) as u64;
        self.transport.advance_to(position.saturating_add(frames));
        self.processed_blocks = self.processed_blocks.saturating_add(1);
    }

    /// Returns the number of callbacks processed while transport was playing.
    pub const fn processed_blocks(&self) -> u64 {
        self.processed_blocks
    }

    /// Converts this processor into the backend-neutral callback type.
    pub fn into_callback(mut self) -> RtCallback {
        Box::new(move |output| self.process(output))
    }
}
