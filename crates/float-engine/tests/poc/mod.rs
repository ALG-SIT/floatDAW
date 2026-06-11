use basedrop::{Collector, Handle, Shared, SharedCell};
use std::fmt;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

const BLOCK_SIZE: usize = 128;
const COLLECT_EVERY_SWAPS: usize = 16;
const ACTIVE: u8 = 1;
const DEACTIVATED: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Distribution {
    pub median: u64,
    pub p99: u64,
    pub max: u64,
}

impl Distribution {
    fn from_samples(samples: &mut [u64]) -> Self {
        assert!(!samples.is_empty());
        samples.sort_unstable();
        let p99_index = (samples.len() * 99).div_ceil(100).saturating_sub(1);
        Self {
            median: samples[samples.len() / 2],
            p99: samples[p99_index],
            max: samples[samples.len() - 1],
        }
    }
}

#[derive(Debug)]
pub struct GateMetrics {
    pub swap_count: usize,
    pub measured_swap_blocks: usize,
    pub elapsed: Duration,
    pub rt_block_ns: Distribution,
    pub collector_delay_swaps: Distribution,
    pub collector_delay_us: Distribution,
    pub allocation_violations: u32,
    pub processors_created: usize,
    pub processors_dropped: usize,
}

impl fmt::Display for GateMetrics {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            concat!(
                "basedrop_gate swaps={} measured_swap_blocks={} elapsed_ms={:.3} ",
                "rt_block_ns_median={} rt_block_ns_p99={} rt_block_ns_max={} ",
                "collector_delay_swaps_median={} collector_delay_swaps_p99={} ",
                "collector_delay_swaps_max={} collector_delay_us_median={} ",
                "collector_delay_us_p99={} collector_delay_us_max={} ",
                "allocation_violations={} processors_created={} processors_dropped={}"
            ),
            self.swap_count,
            self.measured_swap_blocks,
            self.elapsed.as_secs_f64() * 1_000.0,
            self.rt_block_ns.median,
            self.rt_block_ns.p99,
            self.rt_block_ns.max,
            self.collector_delay_swaps.median,
            self.collector_delay_swaps.p99,
            self.collector_delay_swaps.max,
            self.collector_delay_us.median,
            self.collector_delay_us.p99,
            self.collector_delay_us.max,
            self.allocation_violations,
            self.processors_created,
            self.processors_dropped,
        )
    }
}

#[derive(Default)]
struct GateCounters {
    processors_created: AtomicUsize,
    processors_dropped: AtomicUsize,
    graphs_dropped: AtomicUsize,
    controls_dropped: AtomicUsize,
    rt_order_violations: AtomicUsize,
}

struct LifecycleAudit {
    state: AtomicU8,
    graph_dropped: AtomicBool,
    processor_dropped: AtomicBool,
    service_thread: ThreadId,
    counters: Arc<GateCounters>,
}

impl LifecycleAudit {
    fn new(service_thread: ThreadId, counters: Arc<GateCounters>) -> Self {
        Self {
            state: AtomicU8::new(ACTIVE),
            graph_dropped: AtomicBool::new(false),
            processor_dropped: AtomicBool::new(false),
            service_thread,
            counters,
        }
    }

    fn assert_service_thread(&self) {
        assert_eq!(thread::current().id(), self.service_thread);
    }
}

struct RtPluginProcessor {
    value: f32,
    audit: Arc<LifecycleAudit>,
}

impl RtPluginProcessor {
    fn process(&self, output: &mut [f32; BLOCK_SIZE]) {
        if self.audit.state.load(Ordering::Acquire) != ACTIVE {
            self.audit
                .counters
                .rt_order_violations
                .fetch_add(1, Ordering::Relaxed);
        }
        for (sample_index, sample) in output.iter_mut().enumerate() {
            *sample += self.value + sample_index as f32 * 0.000_001;
        }
    }
}

impl Drop for RtPluginProcessor {
    fn drop(&mut self) {
        self.audit.assert_service_thread();
        assert_eq!(self.audit.state.load(Ordering::Acquire), ACTIVE);
        assert!(self.audit.graph_dropped.load(Ordering::Acquire));
        assert!(!self.audit.processor_dropped.swap(true, Ordering::AcqRel));
        self.audit
            .counters
            .processors_dropped
            .fetch_add(1, Ordering::Relaxed);
    }
}

enum CompiledNode {
    Plugin {
        instance_id: u64,
        processor: Shared<RtPluginProcessor>,
    },
    Gain(f32),
}

struct CompiledGraph {
    generation: u64,
    nodes: Vec<CompiledNode>,
    audit: Arc<LifecycleAudit>,
}

impl CompiledGraph {
    fn process(&self, output: &mut [f32; BLOCK_SIZE]) -> f32 {
        output.fill(0.0);
        let mut checksum = 0.0;
        for node in &self.nodes {
            match node {
                CompiledNode::Plugin {
                    instance_id,
                    processor,
                } => {
                    processor.process(output);
                    checksum += *instance_id as f32 * f32::EPSILON;
                }
                CompiledNode::Gain(gain) => {
                    for sample in &mut *output {
                        *sample *= *gain;
                    }
                }
            }
        }
        checksum + output.iter().copied().sum::<f32>()
    }
}

impl Drop for CompiledGraph {
    fn drop(&mut self) {
        self.audit.assert_service_thread();
        assert_eq!(self.audit.state.load(Ordering::Acquire), ACTIVE);
        assert!(!self.audit.graph_dropped.swap(true, Ordering::AcqRel));
        self.audit
            .counters
            .graphs_dropped
            .fetch_add(1, Ordering::Relaxed);
    }
}

struct PluginControlSide {
    audit: Arc<LifecycleAudit>,
    deactivated: bool,
}

impl PluginControlSide {
    fn deactivate(&mut self) {
        self.audit.assert_service_thread();
        assert!(self.audit.graph_dropped.load(Ordering::Acquire));
        assert!(self.audit.processor_dropped.load(Ordering::Acquire));
        assert_eq!(
            self.audit
                .state
                .compare_exchange(ACTIVE, DEACTIVATED, Ordering::AcqRel, Ordering::Acquire)
                .expect("control must still be active"),
            ACTIVE
        );
        self.deactivated = true;
    }
}

impl Drop for PluginControlSide {
    fn drop(&mut self) {
        self.audit.assert_service_thread();
        assert!(self.deactivated);
        assert_eq!(self.audit.state.load(Ordering::Acquire), DEACTIVATED);
        self.audit
            .counters
            .controls_dropped
            .fetch_add(1, Ordering::Relaxed);
    }
}

struct RuntimePluginInstance {
    control: PluginControlSide,
    rt: Shared<RtPluginProcessor>,
}

struct RetirePlan {
    retired_graph: Option<Shared<CompiledGraph>>,
    retired_processors: Vec<Shared<RtPluginProcessor>>,
    control: Option<PluginControlSide>,
    audit: Arc<LifecycleAudit>,
    retired_at: Instant,
    retired_swap: usize,
}

impl RetirePlan {
    fn new(
        retired_graph: Shared<CompiledGraph>,
        instance: RuntimePluginInstance,
        retired_swap: usize,
    ) -> Self {
        let audit = Arc::clone(&instance.control.audit);
        Self {
            retired_graph: Some(retired_graph),
            retired_processors: vec![instance.rt],
            control: Some(instance.control),
            audit,
            retired_at: Instant::now(),
            retired_swap,
        }
    }

    fn release_rt_references(&mut self) {
        drop(self.retired_graph.take());
        self.retired_processors.clear();
    }

    fn collection_complete(&self) -> bool {
        self.audit.graph_dropped.load(Ordering::Acquire)
            && self.audit.processor_dropped.load(Ordering::Acquire)
    }

    fn finish(mut self, completed_swap: usize) -> RetireObservation {
        assert!(self.collection_complete());
        let elapsed_us = u64::try_from(self.retired_at.elapsed().as_micros()).unwrap_or(u64::MAX);
        let mut control = self.control.take().expect("retire plan must own control");
        control.deactivate();
        drop(control);
        RetireObservation {
            delay_swaps: completed_swap.saturating_sub(self.retired_swap) as u64,
            delay_us: elapsed_us,
        }
    }
}

struct RetireObservation {
    delay_swaps: u64,
    delay_us: u64,
}

struct RtLoopResult {
    changed_block_durations_ns: Vec<u64>,
    allocation_violations: u32,
    checksum: f32,
}

fn make_graph(
    handle: &Handle,
    counters: &Arc<GateCounters>,
    generation: u64,
    service_thread: ThreadId,
) -> (Shared<CompiledGraph>, RuntimePluginInstance) {
    counters.processors_created.fetch_add(1, Ordering::Relaxed);
    let audit = Arc::new(LifecycleAudit::new(service_thread, Arc::clone(counters)));
    let processor = Shared::new(
        handle,
        RtPluginProcessor {
            value: generation as f32 * 0.000_1 + 0.25,
            audit: Arc::clone(&audit),
        },
    );
    let graph = Shared::new(
        handle,
        CompiledGraph {
            generation,
            nodes: vec![
                CompiledNode::Plugin {
                    instance_id: generation,
                    processor: processor.clone(),
                },
                CompiledNode::Gain(0.5),
            ],
            audit: Arc::clone(&audit),
        },
    );
    let instance = RuntimePluginInstance {
        control: PluginControlSide {
            audit,
            deactivated: false,
        },
        rt: processor,
    };
    (graph, instance)
}

fn process_rt_loop(
    cell: &SharedCell<CompiledGraph>,
    running: &AtomicBool,
    ready: &AtomicBool,
    observed_generation: &AtomicU64,
    changed_block_durations_ns: &mut Vec<u64>,
) -> f32 {
    let mut output = [0.0; BLOCK_SIZE];
    let mut last_generation = u64::MAX;
    let mut checksum = 0.0;
    ready.store(true, Ordering::Release);

    while running.load(Ordering::Acquire) {
        let started = Instant::now();
        let graph = cell.get();
        let generation = graph.generation;
        checksum += graph.process(&mut output);
        drop(graph);
        let elapsed_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);

        if generation != last_generation {
            if generation != 0 {
                changed_block_durations_ns.push(elapsed_ns);
            }
            last_generation = generation;
        }
        observed_generation.store(generation, Ordering::Release);
        black_box(checksum);
    }

    checksum
}

fn run_rt_loop(
    cell: Arc<SharedCell<CompiledGraph>>,
    running: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    observed_generation: Arc<AtomicU64>,
    swap_count: usize,
    detect_allocations: bool,
) -> RtLoopResult {
    let mut changed_block_durations_ns = Vec::with_capacity(swap_count);

    #[cfg(not(miri))]
    let (checksum, allocation_violations) = if detect_allocations {
        assert_no_alloc::reset_violation_count();
        let checksum = assert_no_alloc::assert_no_alloc(|| {
            process_rt_loop(
                &cell,
                &running,
                &ready,
                &observed_generation,
                &mut changed_block_durations_ns,
            )
        });
        (checksum, assert_no_alloc::violation_count())
    } else {
        (
            process_rt_loop(
                &cell,
                &running,
                &ready,
                &observed_generation,
                &mut changed_block_durations_ns,
            ),
            0,
        )
    };

    #[cfg(miri)]
    let (checksum, allocation_violations) = {
        let _ = detect_allocations;
        (
            process_rt_loop(
                &cell,
                &running,
                &ready,
                &observed_generation,
                &mut changed_block_durations_ns,
            ),
            0,
        )
    };

    RtLoopResult {
        changed_block_durations_ns,
        allocation_violations,
        checksum,
    }
}

fn wait_for_value(value: &AtomicU64, expected: u64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while value.load(Ordering::Acquire) != expected {
        assert!(
            Instant::now() < deadline,
            "RT thread did not observe generation {expected}"
        );
        thread::yield_now();
    }
}

fn collect_ready_plans(
    collector: &mut Collector,
    plans: &mut Vec<RetirePlan>,
    completed_swap: usize,
    observations: &mut Vec<RetireObservation>,
) {
    collector.collect();
    let mut index = 0;
    while index < plans.len() {
        if plans[index].collection_complete() {
            let plan = plans.swap_remove(index);
            observations.push(plan.finish(completed_swap));
        } else {
            index += 1;
        }
    }
}

pub fn run_gate(swap_count: usize, detect_allocations: bool) -> GateMetrics {
    assert!(swap_count > 0);
    let started = Instant::now();
    let service_thread = thread::current().id();
    let counters = Arc::new(GateCounters::default());
    let mut collector = Collector::new();
    let handle = collector.handle();
    let (initial_graph, initial_instance) = make_graph(&handle, &counters, 0, service_thread);
    let cell = Arc::new(SharedCell::new(initial_graph));
    let running = Arc::new(AtomicBool::new(true));
    let ready = Arc::new(AtomicBool::new(false));
    let observed_generation = Arc::new(AtomicU64::new(u64::MAX));

    let rt_thread = {
        let cell = Arc::clone(&cell);
        let running = Arc::clone(&running);
        let ready = Arc::clone(&ready);
        let observed_generation = Arc::clone(&observed_generation);
        thread::spawn(move || {
            run_rt_loop(
                cell,
                running,
                ready,
                observed_generation,
                swap_count,
                detect_allocations,
            )
        })
    };

    while !ready.load(Ordering::Acquire) {
        thread::yield_now();
    }
    wait_for_value(&observed_generation, 0);

    let mut active_instance = Some(initial_instance);
    let mut retire_plans = Vec::with_capacity(COLLECT_EVERY_SWAPS + 1);
    let mut retire_observations = Vec::with_capacity(swap_count + 1);

    for generation in 1..=swap_count {
        let generation_u64 = generation as u64;
        let (new_graph, new_instance) =
            make_graph(&handle, &counters, generation_u64, service_thread);
        let old_graph = cell.replace(new_graph);
        wait_for_value(&observed_generation, generation_u64);

        let old_instance = active_instance
            .replace(new_instance)
            .expect("active instance must exist");
        let mut retire_plan = RetirePlan::new(old_graph, old_instance, generation);
        retire_plan.release_rt_references();
        retire_plans.push(retire_plan);

        if generation % COLLECT_EVERY_SWAPS == 0 {
            collect_ready_plans(
                &mut collector,
                &mut retire_plans,
                generation,
                &mut retire_observations,
            );
        }
    }

    running.store(false, Ordering::Release);
    let rt_result = rt_thread.join().expect("RT thread must not panic");
    black_box(rt_result.checksum);

    let cell = match Arc::try_unwrap(cell) {
        Ok(cell) => cell,
        Err(_) => panic!("RT thread retained the SharedCell"),
    };
    let final_graph = cell.into_inner();
    let final_instance = active_instance.take().expect("active instance must exist");
    let mut final_plan = RetirePlan::new(final_graph, final_instance, swap_count);
    final_plan.release_rt_references();
    retire_plans.push(final_plan);

    let cleanup_deadline = Instant::now() + Duration::from_secs(30);
    while !retire_plans.is_empty() {
        collect_ready_plans(
            &mut collector,
            &mut retire_plans,
            swap_count,
            &mut retire_observations,
        );
        assert!(
            Instant::now() < cleanup_deadline,
            "Collector did not complete all retire plans"
        );
        thread::yield_now();
    }
    collector.collect();

    let processors_created = counters.processors_created.load(Ordering::Acquire);
    let processors_dropped = counters.processors_dropped.load(Ordering::Acquire);
    assert_eq!(processors_created, swap_count + 1);
    assert_eq!(processors_dropped, processors_created);
    assert_eq!(
        counters.graphs_dropped.load(Ordering::Acquire),
        processors_created
    );
    assert_eq!(
        counters.controls_dropped.load(Ordering::Acquire),
        processors_created
    );
    assert_eq!(
        counters.rt_order_violations.load(Ordering::Acquire),
        0,
        "control was deactivated while the RT side could still process"
    );
    assert_eq!(collector.alloc_count(), 0);
    assert_eq!(retire_observations.len(), processors_created);

    drop(handle);
    assert!(
        collector.try_cleanup().is_ok(),
        "Collector retained handles or allocations"
    );

    let mut block_samples = rt_result.changed_block_durations_ns;
    assert_eq!(block_samples.len(), swap_count);
    let measured_swap_blocks = block_samples.len();
    let rt_block_ns = Distribution::from_samples(&mut block_samples);

    let mut delay_swap_samples: Vec<u64> = retire_observations
        .iter()
        .map(|observation| observation.delay_swaps)
        .collect();
    let mut delay_us_samples: Vec<u64> = retire_observations
        .iter()
        .map(|observation| observation.delay_us)
        .collect();

    GateMetrics {
        swap_count,
        measured_swap_blocks,
        elapsed: started.elapsed(),
        rt_block_ns,
        collector_delay_swaps: Distribution::from_samples(&mut delay_swap_samples),
        collector_delay_us: Distribution::from_samples(&mut delay_us_samples),
        allocation_violations: rt_result.allocation_violations,
        processors_created,
        processors_dropped,
    }
}
