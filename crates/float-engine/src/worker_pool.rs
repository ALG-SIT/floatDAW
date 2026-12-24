//! Deadline-aware static-track worker pool for RT graph rendering.

#[path = "platform_scheduler.rs"]
pub mod platform_scheduler;
#[path = "schedule_plan.rs"]
pub mod schedule_plan;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use basedrop::SharedCell;

pub use self::SchedulingDiagnostics as WorkerSchedulingDiagnostics;
use crate::CompiledGraph;
use crate::graph::TransportRenderContext;

pub(crate) struct ParallelRenderContext {
    pub timeline_start: u64,
    pub render_start: u64,
    pub transport: TransportRenderContext,
    pub callback_started_at: Instant,
}
pub use platform_scheduler::{
    ApiInvocationStatus, RestorationFailure, RestorationStatus, SchedulingApplication,
    SchedulingGuard, SchedulingLevel, SchedulingProvider, SchedulingReason, SchedulingReport,
    SchedulingResult,
};
pub use schedule_plan::{BudgetProvenance, CallbackBudget, SchedulePlan};

const MAX_WORKER_POOL_SCRATCH_BYTES: usize = 256 * 1024 * 1024;
const MAX_PRESTARTED_WORKERS: usize = 8;
/// Bounded idle spin after a worker runs out of claims, before it parks. It only covers
/// back-to-back submissions inside one callback (loop-boundary segments); audio
/// callbacks themselves are a whole device period apart and are reached by a wake.
const WORKER_IDLE_SPIN_LIMIT: u32 = 256;
/// Track indexes and counts share one 64-bit claim word: 32-bit job tag, 16-bit track
/// count, 16-bit next unclaimed index.
const MAX_CLAIM_TRACKS: usize = u16::MAX as usize;

/// Job tag of an even publication sequence. Wraps only after 2^32 jobs.
const fn claim_tag(seq: u64) -> u64 {
    (seq >> 1) & 0xffff_ffff
}

const fn pack_claim(tag: u64, tracks: usize, next: usize) -> u64 {
    (tag << 32) | ((tracks as u64 & 0xffff) << 16) | (next as u64 & 0xffff)
}

/// Whether the claim word still belongs to `tag` and has an unclaimed track.
const fn claim_has_remaining(word: u64, tag: u64) -> bool {
    word >> 32 == tag && (word & 0xffff) < ((word >> 16) & 0xffff)
}

/// Marks every unclaimed track of job `tag` as claimed and returns how many there were.
fn cancel_remaining_claims(claim: &AtomicU64, tag: u64) -> usize {
    let mut current = claim.load(Ordering::Acquire);
    loop {
        if !claim_has_remaining(current, tag) {
            return 0;
        }
        let tracks = ((current >> 16) & 0xffff) as usize;
        let next = (current & 0xffff) as usize;
        match claim.compare_exchange_weak(
            current,
            pack_claim(tag, tracks, tracks),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return tracks - next,
            Err(actual) => current = actual,
        }
    }
}

/// Lock-free claim of the next unrendered track of job `tag`.
///
/// The word carries its own tag and track count, so a worker left behind by an earlier
/// job can never claim (or count) a track of a later one. A successful claim acquires the
/// publisher's release store, making that job's metadata visible to the claimant.
fn try_claim(claim: &AtomicU64, tag: u64) -> Option<usize> {
    let mut current = claim.load(Ordering::Acquire);
    loop {
        if !claim_has_remaining(current, tag) {
            return None;
        }
        match claim.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some((current & 0xffff) as usize),
            Err(actual) => current = actual,
        }
    }
}

#[cfg(test)]
static FAIL_WORKER_SPAWN_AT: AtomicUsize = AtomicUsize::new(usize::MAX);
#[cfg(test)]
static PANIC_SPAWN_DIAGNOSTIC: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static PARK_FAILED_SPAWN_WORKER: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static RELEASE_FAILED_SPAWN_WORKER: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static FAILED_SPAWN_CONTROL: Mutex<Option<Arc<WorkerControl>>> = Mutex::new(None);

#[derive(Default)]
struct ProcessBudgetUsage {
    workers: usize,
    bytes: usize,
}

static PROCESS_BUDGET: Mutex<ProcessBudgetUsage> = Mutex::new(ProcessBudgetUsage {
    workers: 0,
    bytes: 0,
});

struct BudgetReservation {
    workers: usize,
    bytes: usize,
}

impl BudgetReservation {
    fn reserve(workers: usize, bytes: usize) -> Option<Self> {
        let mut usage = PROCESS_BUDGET.lock().ok()?;
        let new_workers = usage.workers.checked_add(workers)?;
        let new_bytes = usage.bytes.checked_add(bytes)?;
        if new_workers > MAX_PRESTARTED_WORKERS || new_bytes > MAX_WORKER_POOL_SCRATCH_BYTES {
            return None;
        }
        usage.workers = new_workers;
        usage.bytes = new_bytes;
        Some(Self { workers, bytes })
    }
}

impl Drop for BudgetReservation {
    fn drop(&mut self) {
        if let Ok(mut usage) = PROCESS_BUDGET.lock() {
            usage.workers -= self.workers;
            usage.bytes -= self.bytes;
        }
    }
}

struct Retirement {
    handles: Vec<JoinHandle<()>>,
    current: Arc<SharedCell<CompiledGraph>>,
    control: Arc<WorkerControl>,
    state_lease: Option<crate::state_lease::StateLeaseGuard>,
    _reservation: BudgetReservation,
}

fn reap(retirement: Retirement) {
    let Retirement {
        handles,
        current,
        control,
        state_lease,
        _reservation,
    } = retirement;
    let mut panicked = false;
    for handle in handles {
        if handle.join().is_err() {
            panicked = true;
        }
    }
    if panicked {
        // Keep authority and accounting quarantined when worker integrity is uncertain.
        std::mem::forget((current, control, state_lease, _reservation));
        // Retain authority before diagnostics: even a failed stderr write cannot unwind it.
        eprintln!("Float DAW worker pool quarantined after a worker panic");
    } else {
        drop(state_lease);
        drop(current);
        drop(control);
        drop(_reservation);
    }
}

/// Configuration for opt-in static-track rendering.
///
/// `new` preserves the legacy spin-bounded mode, which has no wall-clock deadline
/// and is not R4-qualified. Add an explicit callback budget and hand off the actual
/// callback start timestamp before treating a pool as deadline-qualified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerPoolConfig {
    /// Number of pre-spawned worker threads.
    pub workers: usize,
    /// Maximum callback frame count covered by preallocated scratch.
    pub max_frames: usize,
    /// Maximum compiled graph tracks covered by preallocated scratch/job slots.
    pub max_tracks: usize,
    /// Legacy poll-iteration limit; not an elapsed-time or callback deadline.
    pub deadline_spin_limit: usize,
    /// Optional honest callback budget and mandatory downstream reserve.
    pub callback_budget: Option<CallbackBudget>,
    /// Track count at or below which the normal serial renderer is preferred.
    pub serial_track_threshold: usize,
    /// Optional OS scheduling mode requested by each worker thread at startup.
    pub scheduling_request: Option<SchedulingLevel>,
}

impl WorkerPoolConfig {
    /// Creates a legacy-compatible configuration with fixed preallocation bounds.
    ///
    /// No callback budget is inferred from frame capacity or a presumed sample rate.
    /// The legacy spin limit is not a time deadline; qualification requires an explicit
    /// `with_callback_budget` profile and callback-start integration.
    pub const fn new(
        workers: usize,
        max_frames: usize,
        max_tracks: usize,
        deadline_spin_limit: usize,
    ) -> Self {
        Self {
            workers,
            max_frames,
            max_tracks,
            deadline_spin_limit,
            callback_budget: None,
            // No universal break-even point is assumed. Profiles set this from measurements.
            serial_track_threshold: 0,
            scheduling_request: None,
        }
    }

    /// Adds a callback budget with an explicit downstream reserve and provenance.
    ///
    /// The callback budget is measured from callback entry. Master processing, fixed-order
    /// mixing, fallback, SRC, format conversion, and safety time are all reserved before the
    /// latest worker adoption point.
    pub fn with_callback_budget(
        mut self,
        callback_ns: u64,
        downstream_reserve_ns: u64,
        provenance: BudgetProvenance,
    ) -> Option<Self> {
        let budget = CallbackBudget::new(callback_ns, downstream_reserve_ns, provenance)?;
        self.callback_budget = Some(budget);
        Some(self)
    }

    /// Selects the serial fallback threshold for a calibrated workload profile.
    pub const fn with_serial_track_threshold(mut self, threshold: usize) -> Self {
        self.serial_track_threshold = threshold;
        self
    }

    /// Requests an operating-system scheduling level for each worker at startup.
    pub const fn with_scheduling_request(mut self, level: SchedulingLevel) -> Self {
        self.scheduling_request = Some(level);
        self
    }
}

struct SchedulingReportCell {
    startup_ready: AtomicBool,
    startup_restoration_error: AtomicU32,
    startup: AtomicU64,
    terminal: AtomicU64,
}

/// Read-only scheduling reports that remain available after the worker pool is dropped.
#[derive(Clone)]
pub struct SchedulingDiagnostics {
    reports: Vec<Arc<SchedulingReportCell>>,
}

impl SchedulingDiagnostics {
    /// Reads one worker's latest bounded lifecycle snapshot.
    pub fn worker_report(&self, worker_index: usize) -> Option<SchedulingReport> {
        self.reports.get(worker_index).and_then(|cell| cell.load())
    }
}

impl SchedulingReportCell {
    fn new() -> Self {
        Self {
            startup_ready: AtomicBool::new(false),
            startup_restoration_error: AtomicU32::new(0),
            startup: AtomicU64::new(0),
            terminal: AtomicU64::new(0),
        }
    }
    fn pack(report: SchedulingReport) -> u64 {
        let req = report.requested.map_or(0, |v| v as u64);
        let eff = report.effective.map_or(0, |v| v as u64);
        let packed = req
            | (eff << 4)
            | ((report.reason as u64) << 8)
            | ((report.api_invocation as u64) << 12)
            | ((report.restoration as u64) << 16)
            | (u64::from(report.native_error.is_some()) << 20)
            | (u64::from(report.restoration_error.is_some()) << 21);
        packed | (u64::from(report.native_error.unwrap_or(0)) << 32)
    }
    fn store(&self, report: SchedulingReport) {
        self.store_before_ready(report, || {});
    }
    fn store_before_ready(&self, report: SchedulingReport, before_ready: impl FnOnce()) {
        // Exactly one worker writes startup once. The immutable words are published
        // together by readiness; readers never spin or consume half-written values.
        self.startup.store(Self::pack(report), Ordering::Relaxed);
        self.startup_restoration_error
            .store(report.restoration_error.unwrap_or(0), Ordering::Relaxed);
        before_ready();
        self.startup_ready.store(true, Ordering::Release);
    }
    fn store_terminal(&self, report: SchedulingReport) {
        self.store_before_terminal(report, || {});
    }
    fn store_before_terminal(&self, report: SchedulingReport, before_terminal: impl FnOnce()) {
        let terminal = (1_u64 << 63)
            | u64::from(report.restoration as u8)
            | (u64::from(report.restoration_error.unwrap_or(0)) << 8)
            | (u64::from(report.restoration_error.is_some()) << 40);
        before_terminal();
        self.terminal.store(terminal, Ordering::Release);
    }
    fn load(&self) -> Option<SchedulingReport> {
        if !self.startup_ready.load(Ordering::Acquire) {
            return None;
        }
        let startup = self.startup.load(Ordering::Relaxed);
        let startup_restoration_error = self.startup_restoration_error.load(Ordering::Relaxed);
        let packed = startup & 0x00ff_ffff;
        let native_error = (startup >> 32) as u32;
        let level = |code| match code {
            1 => Some(SchedulingLevel::MacOsUserInteractive),
            2 => Some(SchedulingLevel::WindowsProAudio),
            3 => Some(SchedulingLevel::MacOsTimeConstraint),
            _ => None,
        };
        let reason = match (packed >> 8) & 0xf {
            0 => SchedulingReason::NotRequested,
            1 => SchedulingReason::ProviderUnavailable,
            2 => SchedulingReason::PermissionDenied,
            3 => SchedulingReason::NativeFailure,
            _ => SchedulingReason::Applied,
        };
        let api_invocation = match (packed >> 12) & 0xf {
            0 => ApiInvocationStatus::NotInvoked,
            1 => ApiInvocationStatus::Invoked,
            2 => ApiInvocationStatus::ReadbackConfirmed,
            3 => ApiInvocationStatus::ReadbackUnavailable,
            _ => ApiInvocationStatus::ReadbackOnly,
        };
        let restoration = match (packed >> 16) & 0xf {
            0 => RestorationStatus::NotRequired,
            1 => RestorationStatus::Pending,
            2 => RestorationStatus::Restored,
            _ => RestorationStatus::Failed,
        };
        let mut report = SchedulingReport {
            requested: level(packed & 0xf),
            effective: level((packed >> 4) & 0xf),
            reason,
            api_invocation,
            native_error: ((packed >> 20) & 1 != 0).then_some(native_error),
            restoration,
            restoration_error: ((packed >> 21) & 1 != 0).then_some(startup_restoration_error),
        };
        let terminal = self.terminal.load(Ordering::Acquire);
        if terminal != 0 {
            report.restoration = match terminal & 0xff {
                2 => RestorationStatus::Restored,
                3 => RestorationStatus::Failed,
                0 => RestorationStatus::NotRequired,
                _ => RestorationStatus::Pending,
            };
            report.restoration_error =
                ((terminal >> 40) & 1 != 0).then_some((terminal >> 8) as u32);
            // A consumed terminal capability can no longer support an effective claim.
            report.effective = None;
        }
        Some(report)
    }
}

struct WorkerSchedulingLease<'a> {
    guard: Option<Box<dyn SchedulingGuard>>,
    report: SchedulingReport,
    report_cell: &'a SchedulingReportCell,
}
impl Drop for WorkerSchedulingLease<'_> {
    fn drop(&mut self) {
        if let Some(mut guard) = self.guard.take() {
            // One initial attempt, then one consuming final attempt. Successful
            // guards make finish idempotent. No native Drop can retry after publication.
            let _ = guard.restore();
            let final_result = guard.finish();
            self.report.restoration_error = match final_result {
                Ok(()) => None,
                Err(RestorationFailure::Native(status)) => Some(status),
                Err(RestorationFailure::ReadbackMismatch) => None,
            };
            self.report.restoration = if final_result.is_ok() {
                RestorationStatus::Restored
            } else {
                RestorationStatus::Failed
            };
            self.report.effective = None;
            self.report_cell.store_terminal(self.report);
        }
    }
}

struct WorkerControl {
    shutdown: AtomicBool,
    hold_for_test: AtomicBool,
    publish_seq: AtomicU64,
    graph_generation: AtomicU64,
    timeline_start: AtomicU64,
    render_base: AtomicU64,
    frames: AtomicUsize,
    tracks: AtomicUsize,
    /// Claim word of the current job; see `try_claim`.
    claim: AtomicU64,
    /// Tracks of the current job whose scratch output is complete (any renderer).
    finished_tracks: AtomicUsize,
    /// Source tracks rendered by worker threads.
    rendered_tracks: AtomicU64,
    /// Source tracks the callback thread rendered itself (work sharing).
    rt_rendered_tracks: AtomicU64,
    /// Idle spin iterations accumulated by workers before parking.
    idle_spin_iterations: AtomicU64,
    /// Number of times a worker blocked in `thread::park`.
    parks: AtomicU64,
    /// Job for which the callback thread promised to claim every leftover track.
    /// Stored before publication, so a worker never has to guess.
    rt_claiming_seq: AtomicU64,
    /// Job whose leftover tracks a worker cancelled because it found a different graph
    /// generation and no callback-thread claimer was promised (worker-only mode).
    render_failed_seq: AtomicU64,
    /// Live callback period used to retune period-dependent scheduling on workers.
    callback_ns: AtomicU64,
    /// Worker thread handles for allocation-free wakes; set once before any publication.
    threads: OnceLock<Box<[Thread]>>,
    #[cfg(test)]
    test_panic_after_scheduling: AtomicBool,
    #[cfg(test)]
    test_stall_claimed: AtomicBool,
    #[cfg(test)]
    test_stalled_workers: AtomicUsize,
    #[cfg(test)]
    test_candidate_claim_seq: AtomicU64,
    #[cfg(test)]
    test_candidate_claim_count: AtomicUsize,
    #[cfg(test)]
    test_pause_before_seq_load: AtomicBool,
    #[cfg(test)]
    test_paused_workers: AtomicUsize,
    #[cfg(test)]
    test_release_seq_load: AtomicBool,
    worker_claimed_seq: Vec<AtomicU64>,
    worker_scheduling_result: Vec<AtomicU8>,
    worker_scheduling_report: Vec<Arc<SchedulingReportCell>>,
    /// Diagnostic: the last sequence each worker finished claiming for.
    worker_done_seq: Vec<AtomicU64>,
    scratch: Vec<Vec<AtomicU32>>,
    previous: Vec<AtomicU32>,
    #[cfg(test)]
    worker_count: usize,
    max_frames: usize,
    max_tracks: usize,
}

/// Preallocated worker pool used only by the owning `RtProcessor`.
///
/// Construct and destroy this object only on a non-realtime thread. Destruction
/// enqueues retirement to a prestarted reaper and waits at most a 100 ms non-RT grace
/// for ordinary retirement acknowledgment. It never joins an unfinished worker.
/// A hung worker keeps its graph, processing lease and resource permits quarantined.
/// Process-wide admission may fail while other pools are active or retiring.
///
/// The owner must drop this pool on a non-RT thread. Drop only signals workers and
/// queues owned retirement state to its prestarted reaper; it never joins on the caller.
pub struct DeadlineWorkerPool {
    current: Arc<SharedCell<CompiledGraph>>,
    control: Arc<WorkerControl>,
    handles: Vec<JoinHandle<()>>,
    next_seq: u64,
    last_published_seq: u64,
    last_submitted_render_end: u64,
    previous_identity: Option<(u64, u64)>,
    previous_frames: usize,
    xrun_count: u64,
    deadline_spin_limit: usize,
    schedule_plan: SchedulePlan,
    callback_budget: Option<CallbackBudget>,
    late_in_flight: bool,
    /// Whether the callback thread claims and renders unclaimed tracks itself.
    rt_participation: bool,
    force_next_miss_for_test: bool,
    force_next_generation_mismatch_for_test: bool,
    #[cfg(test)]
    before_admission_for_test: Option<fn()>,
    #[cfg(test)]
    after_metadata_before_publish_for_test: Option<fn(&WorkerControl, Instant)>,
    /// Makes the callback thread wait (bounded) for a worker to stall on a claimed track.
    #[cfg(test)]
    rt_claims_wait_for_stalled_worker_for_test: bool,
    state_lease: Option<crate::state_lease::StateLeaseGuard>,
    retirement_sender: mpsc::SyncSender<Retirement>,
    retirement_finished: mpsc::Receiver<()>,
    reservation: Option<BudgetReservation>,
}

impl DeadlineWorkerPool {
    pub(crate) fn new(
        current: Arc<SharedCell<CompiledGraph>>,
        config: WorkerPoolConfig,
    ) -> Option<Self> {
        Self::new_with_provider(current, config, platform_scheduler::default_provider())
    }

    fn new_with_provider(
        current: Arc<SharedCell<CompiledGraph>>,
        config: WorkerPoolConfig,
        scheduling_provider: Arc<dyn SchedulingProvider>,
    ) -> Option<Self> {
        if config.workers == 0
            || config.workers > MAX_PRESTARTED_WORKERS
            || config.max_frames == 0
            || config.max_tracks == 0
            || config.max_tracks > MAX_CLAIM_TRACKS
        {
            return None;
        }
        if let Some(budget) = config.callback_budget
            && CallbackBudget::new(
                budget.callback_ns,
                budget.downstream_reserve_ns,
                budget.provenance,
            ) != Some(budget)
        {
            return None;
        }
        let scratch_samples = config.max_frames.checked_mul(2)?;
        let scratch_sample_count = config.max_tracks.checked_mul(scratch_samples)?;
        let scratch_bytes = scratch_sample_count
            .checked_add(scratch_samples)?
            .checked_mul(std::mem::size_of::<AtomicU32>())?;
        let metadata_bytes = config
            .max_tracks
            .checked_mul(std::mem::size_of::<Vec<AtomicU32>>())?
            .checked_add(std::mem::size_of::<Vec<AtomicU32>>() * 2)?
            .checked_add(config.workers.checked_mul(
                std::mem::size_of::<AtomicU64>() * 2
                    + std::mem::size_of::<Vec<AtomicU64>>() * 2
                    + std::mem::size_of::<AtomicU8>()
                    + std::mem::size_of::<Vec<AtomicU8>>()
                    + std::mem::size_of::<JoinHandle<()>>(),
            )?)?;
        // This is a conservative allocation estimate, not a total-RAM bound. It includes
        // scratch, vector metadata, pool/control/retirement objects and channel message slots.
        // Allocator overhead, CompiledGraph/DSP state, and worker/reaper stacks are excluded.
        let total_bytes = scratch_bytes
            .checked_add(metadata_bytes)?
            .checked_add(std::mem::size_of::<WorkerControl>())?
            .checked_add(std::mem::size_of::<DeadlineWorkerPool>())?
            .checked_add(std::mem::size_of::<Retirement>())?
            .checked_add(std::mem::size_of::<Option<Retirement>>().checked_mul(2)?)?;
        let reservation = BudgetReservation::reserve(config.workers, total_bytes)?;
        let schedule_plan = SchedulePlan::new(config.workers, config.serial_track_threshold)?;
        let mut scratch = Vec::with_capacity(config.max_tracks);
        for _ in 0..config.max_tracks {
            let mut track = Vec::with_capacity(scratch_samples);
            for _ in 0..scratch_samples {
                track.push(AtomicU32::new(0));
            }
            scratch.push(track);
        }
        let mut worker_done_seq = Vec::with_capacity(config.workers);
        let mut worker_claimed_seq = Vec::with_capacity(config.workers);
        let mut worker_scheduling_result = Vec::with_capacity(config.workers);
        let mut worker_scheduling_report = Vec::with_capacity(config.workers);
        for _ in 0..config.workers {
            worker_done_seq.push(AtomicU64::new(0));
            worker_claimed_seq.push(AtomicU64::new(0));
            worker_scheduling_result.push(AtomicU8::new(u8::MAX));
            worker_scheduling_report.push(Arc::new(SchedulingReportCell::new()));
        }
        let mut previous = Vec::with_capacity(scratch_samples);
        for _ in 0..scratch_samples {
            previous.push(AtomicU32::new(0));
        }
        let control = Arc::new(WorkerControl {
            shutdown: AtomicBool::new(false),
            hold_for_test: AtomicBool::new(false),
            publish_seq: AtomicU64::new(0),
            graph_generation: AtomicU64::new(0),
            timeline_start: AtomicU64::new(0),
            render_base: AtomicU64::new(0),
            frames: AtomicUsize::new(0),
            tracks: AtomicUsize::new(0),
            claim: AtomicU64::new(0),
            finished_tracks: AtomicUsize::new(0),
            rendered_tracks: AtomicU64::new(0),
            rt_rendered_tracks: AtomicU64::new(0),
            idle_spin_iterations: AtomicU64::new(0),
            parks: AtomicU64::new(0),
            rt_claiming_seq: AtomicU64::new(0),
            render_failed_seq: AtomicU64::new(0),
            callback_ns: AtomicU64::new(config.callback_budget.map_or(0, |b| b.callback_ns)),
            threads: OnceLock::new(),
            #[cfg(test)]
            test_panic_after_scheduling: AtomicBool::new(false),
            #[cfg(test)]
            test_stall_claimed: AtomicBool::new(false),
            #[cfg(test)]
            test_stalled_workers: AtomicUsize::new(0),
            #[cfg(test)]
            test_candidate_claim_seq: AtomicU64::new(0),
            #[cfg(test)]
            test_candidate_claim_count: AtomicUsize::new(0),
            #[cfg(test)]
            test_pause_before_seq_load: AtomicBool::new(
                PARK_FAILED_SPAWN_WORKER.load(Ordering::Acquire),
            ),
            #[cfg(test)]
            test_paused_workers: AtomicUsize::new(0),
            #[cfg(test)]
            test_release_seq_load: AtomicBool::new(false),
            worker_claimed_seq,
            worker_scheduling_result,
            worker_scheduling_report,
            worker_done_seq,
            scratch,
            previous,
            #[cfg(test)]
            worker_count: config.workers,
            max_frames: config.max_frames,
            max_tracks: config.max_tracks,
        });
        let (retirement_sender, retirement_receiver) = mpsc::sync_channel::<Retirement>(1);
        let (retirement_finished_sender, retirement_finished) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("float-worker-reaper".into())
            .spawn(move || {
                if let Ok(retirement) = retirement_receiver.recv() {
                    reap(retirement);
                    let _ = retirement_finished_sender.try_send(());
                }
            })
            .ok()?;
        let mut handles = Vec::with_capacity(config.workers);
        for worker_index in 0..config.workers {
            let worker_current = Arc::clone(&current);
            let worker_control = Arc::clone(&control);
            let scheduling_request = config.scheduling_request;
            let worker_provider = Arc::clone(&scheduling_provider);
            #[cfg(test)]
            let injected_failure = FAIL_WORKER_SPAWN_AT.load(Ordering::Relaxed) == worker_index;
            #[cfg(not(test))]
            let injected_failure = false;
            let spawn_result = if injected_failure {
                Err(std::io::Error::other("injected worker spawn failure"))
            } else {
                thread::Builder::new()
                    .name(format!("float-dsp-worker-{worker_index}"))
                    .spawn(move || {
                        worker_loop(
                            worker_index,
                            worker_current,
                            worker_control,
                            scheduling_request,
                            worker_provider,
                        );
                    })
            };
            match spawn_result {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    #[cfg(test)]
                    let diagnostic_control = Arc::clone(&control);
                    #[cfg(test)]
                    if injected_failure && PARK_FAILED_SPAWN_WORKER.load(Ordering::Acquire) {
                        if PANIC_SPAWN_DIAGNOSTIC.load(Ordering::Relaxed) {
                            *FAILED_SPAWN_CONTROL.lock().unwrap() =
                                Some(Arc::clone(&diagnostic_control));
                        }
                        while control.test_paused_workers.load(Ordering::Acquire) < handles.len() {
                            thread::yield_now();
                        }
                    }
                    control.shutdown.store(true, Ordering::Release);
                    // Shutdown is observed after a wake; publishing a sequence would fabricate work.
                    for handle in &handles {
                        handle.thread().unpark();
                    }
                    let retirement = Retirement {
                        handles,
                        current: Arc::clone(&current),
                        control,
                        state_lease: None,
                        _reservation: reservation,
                    };
                    if let Err(error) = retirement_sender.try_send(retirement) {
                        match error {
                            mpsc::TrySendError::Full(retirement)
                            | mpsc::TrySendError::Disconnected(retirement) => {
                                std::mem::forget(retirement);
                            }
                        }
                    }
                    #[cfg(test)]
                    if PANIC_SPAWN_DIAGNOSTIC.load(Ordering::Relaxed) {
                        *FAILED_SPAWN_CONTROL.lock().unwrap() =
                            Some(Arc::clone(&diagnostic_control));
                        panic!("injected spawn diagnostic failure");
                    }
                    eprintln!("Float DAW worker thread spawn failed; retiring started workers");
                    return None;
                }
            }
        }
        let threads: Box<[Thread]> = handles.iter().map(|h| h.thread().clone()).collect();
        let _ = control.threads.set(threads);
        Some(Self {
            current,
            control,
            handles,
            next_seq: 2,
            last_published_seq: 0,
            last_submitted_render_end: 0,
            previous_identity: None,
            previous_frames: 0,
            xrun_count: 0,
            deadline_spin_limit: config.deadline_spin_limit,
            schedule_plan,
            callback_budget: config.callback_budget,
            late_in_flight: false,
            rt_participation: true,
            force_next_miss_for_test: false,
            force_next_generation_mismatch_for_test: false,
            #[cfg(test)]
            before_admission_for_test: None,
            #[cfg(test)]
            after_metadata_before_publish_for_test: None,
            #[cfg(test)]
            rt_claims_wait_for_stalled_worker_for_test: false,
            state_lease: None,
            retirement_sender,
            retirement_finished,
            reservation: Some(reservation),
        })
    }

    #[cfg(test)]
    pub(crate) fn try_render(
        &mut self,
        graph: &CompiledGraph,
        timeline_start: u64,
        render_start: u64,
        transport_epoch: u64,
        output: &mut [f32],
    ) -> bool {
        self.try_render_with_callback_start(
            graph,
            timeline_start,
            render_start,
            transport_epoch,
            output,
            Instant::now(),
        )
    }

    /// Renders from a real callback start timestamp using the configured deadline budget.
    ///
    /// The timestamp must come from `Instant::now()` in the callback using the same monotonic
    /// clock. This direct-pool entry uses a non-looping transport context; the runtime
    /// passes the physical callback start and complete transport context through its internal entry.
    pub fn try_render_with_callback_start(
        &mut self,
        graph: &CompiledGraph,
        timeline_start: u64,
        render_start: u64,
        transport_epoch: u64,
        output: &mut [f32],
        callback_started_at: Instant,
    ) -> bool {
        self.try_render_callback(
            graph,
            ParallelRenderContext {
                timeline_start,
                render_start,
                transport: TransportRenderContext {
                    playing: true,
                    recording: false,
                    loop_enabled: false,
                    loop_start: 0,
                    loop_end: 0,
                    timeline_epoch: 0,
                    transport_epoch,
                },
                callback_started_at,
            },
            output,
        )
    }

    pub(crate) fn try_render_callback(
        &mut self,
        graph: &CompiledGraph,
        context: ParallelRenderContext,
        output: &mut [f32],
    ) -> bool {
        let ParallelRenderContext {
            timeline_start,
            render_start,
            transport,
            callback_started_at,
        } = context;
        let transport_epoch = transport.transport_epoch;
        if !output.len().is_multiple_of(2) {
            output.fill(0.0);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        }
        let identity = (graph.generation(), transport_epoch);
        if self.previous_identity != Some(identity) {
            self.control
                .previous
                .iter()
                .for_each(|slot| slot.store(0, Ordering::Relaxed));
            self.previous_frames = 0;
            self.previous_identity = Some(identity);
        }
        if self.last_published_seq != 0 && self.is_complete(self.last_published_seq) {
            self.state_lease.take();
            self.late_in_flight = false;
        }
        if self.last_published_seq != 0 && !self.is_complete(self.last_published_seq) {
            self.late_fallback(output);
            return true;
        }
        let frames = output.len() / 2;
        let tracks = graph.parallel_track_count();
        if frames == 0
            || frames > self.control.max_frames
            || tracks == 0
            || tracks > self.control.max_tracks
            || !graph.can_render_static_tracks_parallel()
            // Reject before recording history or advancing any source/Master DSP.
            // The caller falls back to the serial renderer's compiled-size chunks.
            || !graph.retains_parallel_transport_history(frames)
            || self.schedule_plan.should_render_serially(tracks)
        {
            return false;
        }
        let adoption_deadline = match self.callback_budget {
            Some(budget) => {
                match callback_started_at
                    .checked_add(Duration::from_nanos(budget.adoption_window_ns))
                {
                    Some(deadline) => Some(deadline),
                    None => {
                        output.fill(0.0);
                        self.xrun_count = self.xrun_count.saturating_add(1);
                        return true;
                    }
                }
            }
            None => None,
        };
        let past_deadline = || adoption_deadline.is_some_and(|deadline| Instant::now() >= deadline);
        // Nothing has been recorded or leased yet: a callback that is already past its
        // adoption point is rendered by the caller's serial path, never silenced.
        if past_deadline() {
            return false;
        }
        #[cfg(test)]
        if let Some(hook) = self.before_admission_for_test {
            hook();
        }
        if past_deadline() {
            return false;
        }
        let Some(state_lease) = graph.try_state_lease() else {
            output.fill(0.0);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        };
        self.state_lease = Some(state_lease);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(2).max(2);
        let graph_generation = if self.force_next_generation_mismatch_for_test {
            self.force_next_generation_mismatch_for_test = false;
            graph.generation().wrapping_add(1)
        } else {
            graph.generation()
        };
        // From here on the job is always completed: by workers, by this thread, or (only
        // when a worker holds a claimed track past the deadline) by the late fallback.
        let render_base = if graph.is_music_parallel_profile() {
            graph.record_render_time(timeline_start, frames, transport)
        } else {
            timeline_start
        };
        // The previous job passed the completion gate above: its claim word is exhausted,
        // so no worker can claim from it while this metadata is rewritten.
        self.control.publish_seq.store(seq | 1, Ordering::Relaxed);
        self.control
            .graph_generation
            .store(graph_generation, Ordering::Relaxed);
        self.control
            .timeline_start
            .store(timeline_start, Ordering::Relaxed);
        self.control.frames.store(frames, Ordering::Relaxed);
        self.control.tracks.store(tracks, Ordering::Relaxed);
        self.control
            .render_base
            .store(render_base, Ordering::Relaxed);
        self.control.finished_tracks.store(0, Ordering::Relaxed);
        for done in &self.control.worker_done_seq {
            done.store(0, Ordering::Relaxed);
        }
        #[cfg(test)]
        if let Some(hook) = self.after_metadata_before_publish_for_test {
            hook(
                &self.control,
                adoption_deadline.unwrap_or(callback_started_at),
            );
        }
        let tag = claim_tag(seq);
        let rt_claims = self.rt_participation && !self.force_next_miss_for_test;
        self.control
            .rt_claiming_seq
            .store(if rt_claims { seq } else { 0 }, Ordering::Relaxed);
        // Release: a successful claim acquires every metadata store above.
        self.control
            .claim
            .store(pack_claim(tag, tracks, 0), Ordering::Release);
        self.control.publish_seq.store(seq, Ordering::Release);
        self.last_published_seq = seq;
        self.last_submitted_render_end = render_start.saturating_add(frames as u64);
        // One allocation-free wake (dispatch semaphore signal on Apple platforms, futex
        // elsewhere); each woken worker wakes the next while unclaimed tracks remain.
        self.wake_worker(0);

        if self.force_next_miss_for_test {
            self.force_next_miss_for_test = false;
            self.copy_previous(output);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        }

        #[cfg(test)]
        if self.rt_claims_wait_for_stalled_worker_for_test {
            while self.control.test_stalled_workers.load(Ordering::Acquire) == 0 && !past_deadline()
            {
                std::hint::spin_loop();
            }
        }
        let mut spins = 0;
        loop {
            // Work sharing: the callback thread renders every track no worker has claimed
            // yet, in the same per-track code path. A worker that has not woken up, or
            // that found a different graph generation, therefore costs nothing but the
            // tracks this thread renders exactly as the serial renderer would.
            if rt_claims {
                while let Some(track_index) = try_claim(&self.control.claim, tag) {
                    graph.render_static_track_to_atomic(
                        track_index,
                        timeline_start,
                        render_base,
                        frames,
                        &self.control.scratch[track_index],
                    );
                    self.control
                        .rt_rendered_tracks
                        .fetch_add(1, Ordering::Relaxed);
                    self.control.finished_tracks.fetch_add(1, Ordering::Release);
                }
            }
            if self.control.finished_tracks.load(Ordering::Acquire) == tracks {
                if self.control.render_failed_seq.load(Ordering::Relaxed) == seq {
                    // Worker-only mode: a generation mismatch cancelled the job. Only an
                    // identity-matching, same-geometry complete block is reused.
                    self.copy_previous(output);
                    self.xrun_count = self.xrun_count.saturating_add(1);
                    return true;
                }
                break;
            }
            // Only tracks already being rendered by a worker remain. Waiting is bounded;
            // a worker preempted inside one track past the adoption point is the single
            // remaining miss case (its track's DSP state cannot be rendered twice).
            if spins >= self.deadline_spin_limit || past_deadline() {
                self.late_fallback(output);
                return true;
            }
            spins += 1;
            std::hint::spin_loop();
        }
        self.mix_scratch_to_output(tracks, frames, output);
        graph.finish_parallel_master(timeline_start, render_base, output);
        self.store_previous(output);
        true
    }

    fn wake_worker(&self, worker_index: usize) {
        if let Some(thread) = self
            .control
            .threads
            .get()
            .and_then(|threads| threads.get(worker_index))
        {
            thread.unpark();
        }
    }

    pub(crate) fn configure_live_callback_budget(&mut self, frames: usize, sample_rate: u64) {
        let callback_ns = (frames as u64).saturating_mul(1_000_000_000) / sample_rate.max(1);
        self.control
            .callback_ns
            .store(callback_ns.max(2), Ordering::Relaxed);
        // An explicit conservative reserve, not a claim of calibrated break-even or workgroup support.
        self.callback_budget = CallbackBudget::new(
            callback_ns.max(2),
            (callback_ns / 2).max(1),
            BudgetProvenance::Configured,
        );
    }

    /// Number of source tracks actually rendered by worker threads (not submitted jobs).
    pub fn rendered_track_count(&self) -> u64 {
        self.control.rendered_tracks.load(Ordering::Acquire)
    }

    /// Number of source tracks the callback thread rendered itself through work sharing.
    pub fn rt_rendered_track_count(&self) -> u64 {
        self.control.rt_rendered_tracks.load(Ordering::Acquire)
    }

    /// Idle spin iterations workers executed before parking (bounded per wake).
    pub fn worker_idle_spin_count(&self) -> u64 {
        self.control.idle_spin_iterations.load(Ordering::Acquire)
    }

    /// Number of times a worker blocked in its park/wake primitive.
    pub fn worker_park_count(&self) -> u64 {
        self.control.parks.load(Ordering::Acquire)
    }

    /// Disables callback-thread work sharing so tests can force worker-only completion.
    #[doc(hidden)]
    pub fn set_rt_participation_for_test(&mut self, enabled: bool) {
        self.rt_participation = enabled;
    }

    /// Returns worker-pool deadline misses handled by the bounded fallback path.
    pub const fn xrun_count(&self) -> u64 {
        self.xrun_count
    }

    pub(crate) const fn submitted_render_end(&self) -> u64 {
        self.last_submitted_render_end
    }

    pub(crate) fn is_quiescent(&self) -> bool {
        self.last_published_seq == 0 || self.is_complete(self.last_published_seq)
    }

    pub(crate) fn poll_quiescent(&mut self) -> bool {
        if !self.is_quiescent() {
            return false;
        }
        self.state_lease.take();
        self.late_in_flight = false;
        true
    }

    #[doc(hidden)]
    pub fn hold_for_test(&self, hold: bool) {
        self.control.hold_for_test.store(hold, Ordering::Release);
    }

    #[doc(hidden)]
    pub const fn submission_watermark_for_test(&self) -> u64 {
        self.last_published_seq
    }

    #[doc(hidden)]
    pub fn worker_claimed_for_test(&self, sequence: u64) -> bool {
        self.control
            .worker_claimed_seq
            .iter()
            .all(|claimed| claimed.load(Ordering::Acquire) == sequence)
    }

    #[cfg(test)]
    fn stall_claimed_for_test(&self, stall: bool) {
        self.control
            .test_stall_claimed
            .store(stall, Ordering::Release);
    }

    /// Returns the OS scheduling request result reported by one worker, if it has started.
    pub fn worker_scheduling_result(&self, worker_index: usize) -> Option<SchedulingResult> {
        self.control
            .worker_scheduling_result
            .get(worker_index)
            .and_then(|result| SchedulingResult::from_atomic_code(result.load(Ordering::Acquire)))
    }

    /// Reads the coherent fixed-size scheduling lifecycle report for one worker.
    pub fn worker_scheduling_report(&self, worker_index: usize) -> Option<SchedulingReport> {
        self.control
            .worker_scheduling_report
            .get(worker_index)
            .and_then(|cell| cell.load())
    }

    /// Returns a read-only handle that can inspect worker scheduling after pool destruction.
    pub fn scheduling_diagnostics(&self) -> SchedulingDiagnostics {
        SchedulingDiagnostics {
            reports: self.control.worker_scheduling_report.clone(),
        }
    }

    /// Replaces the wall-clock callback budget used by subsequent callbacks.
    #[cfg(test)]
    pub(crate) fn set_callback_budget_for_test(&mut self, budget: CallbackBudget) {
        self.callback_budget = Some(budget);
    }

    #[doc(hidden)]
    pub fn set_deadline_spin_limit_for_test(&mut self, limit: usize) {
        self.deadline_spin_limit = limit;
    }

    #[doc(hidden)]
    pub fn force_next_miss_for_test(&mut self) {
        self.force_next_miss_for_test = true;
    }

    #[doc(hidden)]
    pub fn force_next_generation_mismatch_for_test(&mut self) {
        self.force_next_generation_mismatch_for_test = true;
    }

    /// Whether every track of the published job `seq` has finished rendering.
    ///
    /// Once true no worker touches graph state for `seq`: a worker only renders between
    /// a successful claim and its `finished_tracks` increment.
    fn is_complete(&self, seq: u64) -> bool {
        seq == self.last_published_seq
            && self.control.finished_tracks.load(Ordering::Acquire)
                == self.control.tracks.load(Ordering::Relaxed)
    }

    fn mix_scratch_to_output(&self, tracks: usize, frames: usize, output: &mut [f32]) {
        for frame in 0..frames {
            let sample = frame * 2;
            let mut left = 0.0;
            let mut right = 0.0;
            for track in 0..tracks {
                left += f32::from_bits(self.control.scratch[track][sample].load(Ordering::Relaxed));
                right +=
                    f32::from_bits(self.control.scratch[track][sample + 1].load(Ordering::Relaxed));
            }
            output[sample] = left;
            output[sample + 1] = right;
        }
    }

    fn store_previous(&mut self, output: &[f32]) {
        self.previous_frames = output.len();
        for (slot, sample) in self.control.previous.iter().zip(output.iter()) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
    }

    fn copy_previous(&self, output: &mut [f32]) {
        if output.len() != self.previous_frames {
            output.fill(0.0);
            return;
        }
        for (sample, slot) in output.iter_mut().zip(self.control.previous.iter()) {
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
    }

    /// Reuses the previous block for one late callback, then stays silent until quiescence.
    fn late_fallback(&mut self, output: &mut [f32]) {
        if self.late_in_flight || output.len() > self.control.previous.len() {
            output.fill(0.0);
        } else {
            self.copy_previous(output);
        }
        self.late_in_flight = true;
        self.xrun_count = self.xrun_count.saturating_add(1);
    }
}

impl Drop for DeadlineWorkerPool {
    fn drop(&mut self) {
        self.control.shutdown.store(true, Ordering::Release);
        // Parked workers observe shutdown after this wake; a synthetic even sequence would
        // look like a job.
        for handle in &self.handles {
            handle.thread().unpark();
        }
        let retirement = Retirement {
            handles: std::mem::take(&mut self.handles),
            current: Arc::clone(&self.current),
            control: Arc::clone(&self.control),
            state_lease: self.state_lease.take(),
            _reservation: self.reservation.take().expect("pool reservation exists"),
        };
        if let Err(error) = self.retirement_sender.try_send(retirement) {
            // A disconnected/full reaper cannot prove workers stopped. Leak owned state safely.
            match error {
                mpsc::TrySendError::Full(retirement)
                | mpsc::TrySendError::Disconnected(retirement) => std::mem::forget(retirement),
            }
            // Ownership must be retained before diagnostics that could unwind.
            eprintln!("Float DAW worker pool quarantined because its reaper is unavailable");
            return;
        }
        // Ordinary shutdown must release the RtProcessor attachment before its service
        // shutdown call. Only this non-RT destructor waits, and only for a bounded grace;
        // a hung worker remains owned by the reaper after the timeout.
        let _ = self
            .retirement_finished
            .recv_timeout(Duration::from_millis(100));
    }
}

fn worker_loop(
    worker_index: usize,
    current: Arc<SharedCell<CompiledGraph>>,
    control: Arc<WorkerControl>,
    scheduling_request: Option<SchedulingLevel>,
    provider: Arc<dyn SchedulingProvider>,
) {
    let report_cell = &control.worker_scheduling_report[worker_index];
    let SchedulingApplication { mut report, guard } = match scheduling_request {
        Some(level) => provider.request(level),
        None => SchedulingApplication {
            report: SchedulingReport::unavailable(None),
            guard: None,
        },
    };
    let request_matches = report.requested == scheduling_request;
    report.requested = scheduling_request;
    let applied_is_valid = report.reason == SchedulingReason::Applied
        && request_matches
        && guard.is_some()
        && report.effective == scheduling_request
        && scheduling_request.is_some()
        && report.api_invocation == ApiInvocationStatus::ReadbackConfirmed;
    if report.reason == SchedulingReason::Applied && !applied_is_valid {
        report.reason = SchedulingReason::NativeFailure;
        report.effective = None;
        report.api_invocation = if report.api_invocation == ApiInvocationStatus::NotInvoked {
            ApiInvocationStatus::NotInvoked
        } else {
            ApiInvocationStatus::ReadbackUnavailable
        };
    }
    if !applied_is_valid {
        report.effective = None;
    }
    if guard.is_some() {
        // Even contradictory responses retain cleanup ownership on this worker.
        report.restoration = RestorationStatus::Pending;
    } else if report.restoration == RestorationStatus::Pending {
        // Without ownership the provider cannot substantiate pending cleanup.
        report.restoration = RestorationStatus::Failed;
    }
    report_cell.store(report);
    let scheduling_result = match report.reason {
        SchedulingReason::PermissionDenied => SchedulingResult::PermissionDenied,
        SchedulingReason::Applied if applied_is_valid => scheduling_request
            .map_or(SchedulingResult::Unsupported, |level| {
                SchedulingResult::Applied { level }
            }),
        _ => SchedulingResult::Unsupported,
    };
    control.worker_scheduling_result[worker_index]
        .store(scheduling_result.to_atomic_code(), Ordering::Release);
    let mut scheduling_lease = WorkerSchedulingLease {
        guard,
        report,
        report_cell,
    };
    let mut applied_callback_ns = 0_u64;
    let mut last_seq = 0;
    let mut idle_spins = 0_u32;
    while !control.shutdown.load(Ordering::Acquire) {
        #[cfg(test)]
        assert!(
            !control
                .test_panic_after_scheduling
                .swap(false, Ordering::AcqRel),
            "deterministic worker-loop unwind after scheduling acquisition"
        );
        #[cfg(test)]
        if control.test_pause_before_seq_load.load(Ordering::Acquire) {
            control.test_paused_workers.fetch_add(1, Ordering::AcqRel);
            while !control.test_release_seq_load.load(Ordering::Acquire)
                && !(PARK_FAILED_SPAWN_WORKER.load(Ordering::Acquire)
                    && RELEASE_FAILED_SPAWN_WORKER.load(Ordering::Acquire))
            {
                thread::yield_now();
            }
        }
        let seq = control.publish_seq.load(Ordering::Acquire);
        if seq == 0 || seq == last_seq || seq & 1 == 1 {
            if idle_spins < WORKER_IDLE_SPIN_LIMIT {
                idle_spins += 1;
                std::hint::spin_loop();
            } else {
                control
                    .idle_spin_iterations
                    .fetch_add(u64::from(idle_spins), Ordering::Relaxed);
                idle_spins = 0;
                control.parks.fetch_add(1, Ordering::Relaxed);
                // Blocks until the publisher's (or Drop's) unpark. The park token makes a
                // wake between the sequence check above and this call return immediately.
                thread::park();
            }
            continue;
        }
        // A worker preempted between the loop condition and the sequence load (or a
        // parked worker that never visited the latest job and was woken only by Drop)
        // must not start visiting that job once shutdown is visible: no chained wake,
        // no claim attempt and no completion marker after Drop began retirement.
        if control.shutdown.load(Ordering::Acquire) {
            break;
        }
        control
            .idle_spin_iterations
            .fetch_add(u64::from(idle_spins), Ordering::Relaxed);
        idle_spins = 0;
        last_seq = seq;
        let tag = claim_tag(seq);
        // Wake chaining keeps the callback thread at a single wake syscall.
        if claim_has_remaining(control.claim.load(Ordering::Relaxed), tag)
            && let Some(next) = control
                .threads
                .get()
                .and_then(|threads| threads.get(worker_index + 1))
        {
            next.unpark();
        }
        #[cfg(test)]
        control.worker_claimed_seq[worker_index].store(seq, Ordering::Release);
        #[cfg(test)]
        if control.test_candidate_claim_seq.load(Ordering::Acquire) == seq {
            control
                .test_candidate_claim_count
                .fetch_add(1, Ordering::AcqRel);
        }
        while control.hold_for_test.load(Ordering::Acquire)
            && !control.shutdown.load(Ordering::Acquire)
        {
            control.worker_claimed_seq[worker_index].store(seq, Ordering::Release);
            thread::yield_now();
        }
        let graph = current.get();
        // A stale generation word (from a later job) can only be read once this job's
        // claim word is exhausted, in which case no claim below succeeds anyway.
        if graph.generation() == control.graph_generation.load(Ordering::Relaxed) {
            while let Some(track_index) = try_claim(&control.claim, tag) {
                #[cfg(test)]
                if control.test_stall_claimed.load(Ordering::Acquire) {
                    control.test_stalled_workers.fetch_add(1, Ordering::AcqRel);
                    while control.test_stall_claimed.load(Ordering::Acquire) {
                        control.worker_claimed_seq[worker_index].store(seq, Ordering::Release);
                        thread::yield_now();
                    }
                }
                // The successful claim acquired this job's metadata.
                let timeline_start = control.timeline_start.load(Ordering::Relaxed);
                let frames = control.frames.load(Ordering::Relaxed);
                let render_base = control.render_base.load(Ordering::Relaxed);
                graph.render_static_track_to_atomic(
                    track_index,
                    timeline_start,
                    render_base,
                    frames,
                    &control.scratch[track_index],
                );
                control.rendered_tracks.fetch_add(1, Ordering::Relaxed);
                // Release publishes this track's scratch to the adopting callback.
                control.finished_tracks.fetch_add(1, Ordering::Release);
            }
        } else if control.rt_claiming_seq.load(Ordering::Relaxed) != seq {
            // Never render a graph the callback did not publish. Without a promised
            // callback-thread claimer, cancel the leftovers so the job still completes.
            let cancelled = cancel_remaining_claims(&control.claim, tag);
            if cancelled != 0 {
                control.render_failed_seq.store(seq, Ordering::Relaxed);
                control
                    .finished_tracks
                    .fetch_add(cancelled, Ordering::Release);
            }
        }
        // Otherwise the callback thread claims and renders every leftover track itself.
        drop(graph);
        control.worker_done_seq[worker_index].store(seq, Ordering::Release);
        // Period-dependent scheduling (time-constraint) follows the live callback period.
        let callback_ns = control.callback_ns.load(Ordering::Relaxed);
        if callback_ns != 0 && callback_ns != applied_callback_ns {
            applied_callback_ns = callback_ns;
            if let Some(guard) = scheduling_lease.guard.as_mut() {
                guard.retune(callback_ns);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod m4_tests {
    include!("worker_pool_scheduling_tests.rs");
    #[cfg(target_os = "macos")]
    #[test]
    fn m4_patched_default_provider_uses_native_worker_ownership() {
        let _scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(1));
        let pool = DeadlineWorkerPool::new(
            current,
            WorkerPoolConfig::new(1, 8, 1, 10)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        )
        .unwrap();
        let diagnostics = pool.scheduling_diagnostics();
        let report = v3_wait_report(&diagnostics);
        assert_ne!(report.reason, SchedulingReason::NotRequested);
        assert_ne!(report.api_invocation, ApiInvocationStatus::NotInvoked);
        if report.reason == SchedulingReason::Applied {
            assert_eq!(
                report.effective,
                Some(SchedulingLevel::MacOsUserInteractive)
            );
            assert_eq!(
                report.api_invocation,
                ApiInvocationStatus::ReadbackConfirmed
            );
            assert_eq!(report.restoration, RestorationStatus::Pending);
        }
        drop(pool);
        assert_ne!(
            diagnostics.worker_report(0).unwrap().restoration,
            RestorationStatus::Pending
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn m4_automatic_profile_workers_run_time_constrained_and_restore() {
        let _scope = test_budget_scope();
        let config = crate::runtime::automatic_worker_pool_config(2);
        assert_eq!(
            config.scheduling_request,
            Some(SchedulingLevel::MacOsTimeConstraint)
        );
        let (_collector, current) = shared_graph(test_graph(1));
        let mut pool = DeadlineWorkerPool::new(current, config).unwrap();
        // Retuning to the live period happens on the worker after its next job.
        pool.configure_live_callback_budget(128, 48_000);
        let diagnostics = pool.scheduling_diagnostics();
        for worker in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(2);
            let report = loop {
                if let Some(report) = diagnostics.worker_report(worker) {
                    break report;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            };
            assert_eq!(report.reason, SchedulingReason::Applied, "worker {worker}");
            assert_eq!(report.effective, Some(SchedulingLevel::MacOsTimeConstraint));
            assert_eq!(
                report.api_invocation,
                ApiInvocationStatus::ReadbackConfirmed
            );
            assert_eq!(report.restoration, RestorationStatus::Pending);
            assert_eq!(
                pool.worker_scheduling_result(worker),
                Some(SchedulingResult::Applied {
                    level: SchedulingLevel::MacOsTimeConstraint
                })
            );
        }
        drop(pool);
        for worker in 0..2 {
            assert_eq!(
                diagnostics.worker_report(worker).unwrap().restoration,
                RestorationStatus::Restored
            );
        }
    }
    use super::*;
    use basedrop::{Collector, Shared};
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
        EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
        PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
        TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
    };
    use float_media::MediaBuffer;

    #[global_allocator]
    static TEST_ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    static TEST_POOL_BUDGET: Mutex<()> = Mutex::new(());
    static POST_METADATA_HOOK_REACHED: AtomicBool = AtomicBool::new(false);

    fn expire_after_metadata(control: &WorkerControl, deadline: Instant) {
        assert_eq!(control.publish_seq.load(Ordering::Acquire) & 1, 1);
        assert_eq!(control.finished_tracks.load(Ordering::Acquire), 0);
        assert!(
            control
                .worker_done_seq
                .iter()
                .all(|done| done.load(Ordering::Acquire) == 0)
        );
        POST_METADATA_HOOK_REACHED.store(true, Ordering::Release);
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
    }

    pub(crate) fn test_budget_scope() -> std::sync::MutexGuard<'static, ()> {
        let scope = TEST_POOL_BUDGET
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if PROCESS_BUDGET.lock().unwrap().workers == 0 {
                return scope;
            }
            assert!(
                Instant::now() < deadline,
                "previous fixture resources remain quarantined"
            );
            thread::yield_now();
        }
    }

    fn test_graph(track_count: usize) -> CompiledGraph {
        test_graph_generation(track_count, 1)
    }

    fn test_graph_with_stateful_builtin(track_count: usize) -> CompiledGraph {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x4_000));
        let samples: Arc<[f32]> = Arc::from([
            0.125_f32, 0.25, 0.375, 0.5, -0.125, -0.25, -0.375, -0.5, 0.25, 0.125, 0.5, 0.375,
            -0.25, -0.125, -0.5, -0.375,
        ]);
        let extent = ClipExtent::samples(samples.len() as i64).unwrap();
        let tracks = (0..track_count)
            .map(|index| {
                let clip = Clip::new(
                    ClipId::from_uuid(uuid::Uuid::from_u128(0x4_100 + index as u128)),
                    ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent,
                    ClipContent::Audio(
                        AudioClipContent::new(
                            media_id,
                            SampleTime::ZERO,
                            samples.len() as i64,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    ClipFades::default(),
                    Db::UNITY,
                )
                .unwrap();
                let eq_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x4_500 + index as u128));
                let mut eq = EffectInstance::new(
                    eq_id,
                    PluginId {
                        backend: PluginBackendKind::BuiltIn,
                        id: "float.eq".into(),
                    },
                    "Stateful fixture EQ",
                    0,
                );
                eq.set_param("low_gain_db".into(), -18.0);
                Track::from_parts(
                    TrackId::from_uuid(uuid::Uuid::from_u128(0x4_200 + index as u128)),
                    TrackKind::Audio,
                    format!("M4 stateful track {index}"),
                    vec![clip],
                    vec![eq],
                    Vec::new(),
                    TrackMixState::default(),
                )
            })
            .collect();
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x4_300)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            tracks,
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/m4-stateful-test.wav",
                "m4-stateful-test",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = crate::PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(samples, 1, sample_rate).unwrap(),
        )]);
        let graph = crate::GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        for index in 0..track_count {
            assert!(graph.preview_effect_parameter(
                InstanceId::from_uuid(uuid::Uuid::from_u128(0x4_500 + index as u128)),
                "low_gain_db",
                -18.0,
            ));
        }
        graph
    }

    fn test_graph_generation(track_count: usize, generation: u64) -> CompiledGraph {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x4_000));
        let samples: Arc<[f32]> = Arc::from([
            0.125_f32, 0.25, 0.375, 0.5, -0.125, -0.25, -0.375, -0.5, 0.25, 0.125, 0.5, 0.375,
            -0.25, -0.125, -0.5, -0.375,
        ]);
        let extent = ClipExtent::samples(samples.len() as i64).unwrap();
        let tracks = (0..track_count)
            .map(|index| {
                let clip = Clip::new(
                    ClipId::from_uuid(uuid::Uuid::from_u128(0x4_100 + index as u128)),
                    ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent,
                    ClipContent::Audio(
                        AudioClipContent::new(
                            media_id,
                            SampleTime::ZERO,
                            samples.len() as i64,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    ClipFades::default(),
                    Db::UNITY,
                )
                .unwrap();
                Track::with_clips(
                    TrackId::from_uuid(uuid::Uuid::from_u128(0x4_200 + index as u128)),
                    TrackKind::Audio,
                    format!("M4 track {index}"),
                    vec![clip],
                    TrackMixState::default(),
                )
            })
            .collect();
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x4_300)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            tracks,
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/m4-test.wav",
                "m4-test",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = crate::PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(samples, 1, sample_rate).unwrap(),
        )]);
        crate::GraphCompiler::default()
            .compile(&project, &media, generation)
            .unwrap()
    }

    fn budgeted_config(workers: usize, callback_ns: u64, reserve_ns: u64) -> WorkerPoolConfig {
        WorkerPoolConfig::new(workers, 8, 8, 1_000_000)
            .with_callback_budget(callback_ns, reserve_ns, BudgetProvenance::Configured)
            .unwrap()
            .with_serial_track_threshold(0)
    }

    fn shared_graph(graph: CompiledGraph) -> (Collector, Arc<SharedCell<CompiledGraph>>) {
        let collector = Collector::new();
        let handle = collector.handle();
        let graph = Shared::new(&handle, graph);
        (collector, Arc::new(SharedCell::new(graph)))
    }

    #[test]
    fn m4_real_pool_matches_serial_waveform_with_fixed_mix_order() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let mut expected = [0.0; 16];
        graph.render_offline_block(0, &mut expected);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut actual = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut actual));
        assert_eq!(
            actual.map(f32::to_bits),
            expected.map(f32::to_bits),
            "worker result must preserve serial per-track mix order"
        );
    }

    #[test]
    fn m4_expiry_after_time_recording_still_completes_serial_equal_on_callback_thread() {
        // Once render time is recorded the job must complete; an expired adoption point
        // no longer silences the block. Workers held before claiming leave every track
        // to the callback thread, which renders exactly the serial result.
        let _budget_scope = test_budget_scope();
        let serial = test_graph_with_stateful_builtin(4);
        let (_collector, current) = shared_graph(test_graph_with_stateful_builtin(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 50_000_000),
        )
        .unwrap();
        let mut expected = [0.0; 16];
        let mut output = [9.0; 16];
        for (block, timeline) in [0_u64, 8].into_iter().enumerate() {
            serial.render_offline_block(timeline, &mut expected);
            pool.hold_for_test(true);
            pool.after_metadata_before_publish_for_test =
                (block == 0).then_some(expire_after_metadata as fn(&WorkerControl, Instant));
            POST_METADATA_HOOK_REACHED.store(false, Ordering::Relaxed);
            let worker_before = pool.rendered_track_count();
            let rt_before = pool.rt_rendered_track_count();
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| {
                assert!(pool.try_render_with_callback_start(
                    &graph,
                    timeline,
                    timeline,
                    0,
                    &mut output,
                    Instant::now(),
                ));
            });
            assert_eq!(assert_no_alloc::violation_count(), 0);
            assert_eq!(
                POST_METADATA_HOOK_REACHED.load(Ordering::Acquire),
                block == 0
            );
            assert_eq!(
                output.map(f32::to_bits),
                expected.map(f32::to_bits),
                "block {block}"
            );
            assert_eq!(pool.xrun_count(), 0);
            assert_eq!(pool.rt_rendered_track_count() - rt_before, 4);
            assert_eq!(pool.rendered_track_count(), worker_before);
            assert!(pool.is_quiescent());
            pool.hold_for_test(false);
        }
        assert!(output.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn m4_held_workers_never_cause_silence_or_repeated_blocks() {
        // The original dropout: workers that miss the adoption window produced one copied
        // block followed by silence. With work sharing the callback thread claims every
        // unclaimed track and the output stays bit-identical to the serial renderer.
        let _budget_scope = test_budget_scope();
        let serial = test_graph_with_stateful_builtin(6);
        let (_collector, current) = shared_graph(test_graph_with_stateful_builtin(6));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            WorkerPoolConfig::new(2, 8, 8, usize::MAX)
                .with_callback_budget(2_000_000, 1_000_000, BudgetProvenance::Configured)
                .unwrap(),
        )
        .unwrap();
        pool.hold_for_test(true);
        let mut expected = [0.0; 16];
        let mut output = [0.0; 16];
        for block in 0..16_u64 {
            serial.render_offline_block(block * 8, &mut expected);
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| {
                assert!(pool.try_render(&graph, block * 8, block * 8, 0, &mut output));
            });
            assert_eq!(assert_no_alloc::violation_count(), 0);
            assert_eq!(
                output.map(f32::to_bits),
                expected.map(f32::to_bits),
                "block {block}"
            );
        }
        assert_eq!(pool.xrun_count(), 0);
        assert_eq!(pool.rendered_track_count(), 0);
        assert_eq!(pool.rt_rendered_track_count(), 16 * 6);
        pool.hold_for_test(false);
        // Chained wake only reaches the next parked worker while unclaimed tracks remain,
        // and the callback thread may have exhausted the first job before any chain ran.
        // Wake every worker so each one visits the latest (exhausted) job.
        for worker in pool.control.threads.get().unwrap().iter() {
            worker.unpark();
        }
        // Released workers find exhausted claim words and never replay a block.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !pool.worker_claimed_for_test(pool.submission_watermark_for_test()) {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        thread::sleep(Duration::from_millis(20));
        assert_eq!(pool.rendered_track_count(), 0);
        serial.render_offline_block(16 * 8, &mut expected);
        assert!(pool.try_render(&graph, 16 * 8, 16 * 8, 0, &mut output));
        assert_eq!(output.map(f32::to_bits), expected.map(f32::to_bits));
    }

    #[test]
    fn m4_parked_workers_wake_render_and_stop_spinning_when_idle() {
        let _budget_scope = test_budget_scope();
        let serial = test_graph_with_stateful_builtin(4);
        let (_collector, current) = shared_graph(test_graph_with_stateful_builtin(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 1_000_000_000, 500_000_000),
        )
        .unwrap();
        // Worker-only completion proves every block was reached through a wake.
        pool.set_rt_participation_for_test(false);
        let wait_parked = |pool: &DeadlineWorkerPool, parks: u64| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while pool.worker_park_count() < parks {
                assert!(Instant::now() < deadline, "workers never parked");
                thread::yield_now();
            }
        };
        wait_parked(&pool, 2);
        let mut expected = [0.0; 16];
        let mut output = [0.0; 16];
        let blocks = 8_u64;
        for block in 0..blocks {
            // Let every worker park before the next publication.
            thread::sleep(Duration::from_millis(5));
            serial.render_offline_block(block * 8, &mut expected);
            assert!(pool.try_render(&graph, block * 8, block * 8, 0, &mut output));
            assert_eq!(output.map(f32::to_bits), expected.map(f32::to_bits));
        }
        assert_eq!(pool.xrun_count(), 0);
        assert_eq!(pool.rendered_track_count(), blocks * 4);
        assert_eq!(pool.rt_rendered_track_count(), 0);
        thread::sleep(Duration::from_millis(20));
        let idle_spins = pool.worker_idle_spin_count();
        let parks = pool.worker_park_count();
        // Each wake costs at most one bounded spin before the worker blocks again.
        assert!(parks >= 2 + blocks, "parks={parks}");
        assert!(
            idle_spins <= parks * u64::from(WORKER_IDLE_SPIN_LIMIT),
            "idle_spins={idle_spins} parks={parks}"
        );
        // Idle with no publications: parked workers execute no spin iterations at all.
        thread::sleep(Duration::from_millis(200));
        assert_eq!(pool.worker_idle_spin_count(), idle_spins);
        assert_eq!(pool.worker_park_count(), parks);
    }

    #[test]
    fn m4_drop_retires_parked_workers_promptly() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(4, 100_000_000, 50_000_000),
        )
        .unwrap();
        let mut output = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut output));
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.worker_park_count() < 4 || !pool.poll_quiescent() {
            assert!(Instant::now() < deadline, "workers never parked");
            thread::yield_now();
        }
        thread::sleep(Duration::from_millis(20));
        let control = Arc::clone(&pool.control);
        let started = Instant::now();
        drop(pool);
        let elapsed = started.elapsed();
        // Drop's bounded grace observes the reaper's join of every woken worker.
        assert!(
            elapsed < Duration::from_millis(100),
            "drop took {elapsed:?}"
        );
        assert_eq!(
            Arc::strong_count(&control),
            1,
            "parked workers did not retire"
        );
        assert_eq!(PROCESS_BUDGET.lock().unwrap().workers, 0);
    }

    #[test]
    fn m4_late_worker_retains_one_lease_silences_and_never_republishes_until_quiescent() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut previous = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut previous));
        assert_eq!(pool.xrun_count(), 0);
        assert!(previous.iter().any(|sample| *sample != 0.0));
        let rt_rendered_first = pool.rt_rendered_track_count();

        // The single remaining miss: a worker holds a claimed track (its DSP state
        // cannot be rendered twice) past the adoption point. The callback thread renders
        // every other track, then falls back.
        pool.stall_claimed_for_test(true);
        pool.rt_claims_wait_for_stalled_worker_for_test = true;
        let mut output = [0.0; 16];
        assert!(pool.try_render_with_callback_start(&graph, 8, 8, 0, &mut output, Instant::now(),));
        pool.rt_claims_wait_for_stalled_worker_for_test = false;
        assert_eq!(output, previous);
        assert_eq!(pool.xrun_count(), 1);
        assert_eq!(pool.rt_rendered_track_count(), 3 + rt_rendered_first);
        let sequence = pool.submission_watermark_for_test();
        assert_ne!(sequence, 0);
        assert!(!pool.poll_quiescent());
        assert!(pool.state_lease.is_some());

        for _ in 0..8 {
            output.fill(1.0);
            assert!(pool.try_render(&graph, 16, 16, 0, &mut output));
            assert_eq!(output, [0.0; 16]);
            assert_eq!(pool.submission_watermark_for_test(), sequence);
            assert!(!pool.poll_quiescent());
        }

        pool.stall_claimed_for_test(false);
        for _ in 0..1_000_000 {
            if pool.poll_quiescent() {
                break;
            }
            thread::yield_now();
        }
        assert!(pool.is_quiescent());
        assert!(pool.state_lease.is_none());
    }

    #[test]
    fn m4_callback_already_past_adoption_point_returns_to_serial_path() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        let callback_started_at = Instant::now() - Duration::from_secs(1);
        let mut output = [9.0; 16];
        // Nothing is recorded or leased: the caller renders this callback serially.
        assert!(!pool.try_render_with_callback_start(
            &graph,
            0,
            0,
            0,
            &mut output,
            callback_started_at,
        ));
        assert_eq!(output, [9.0; 16]);
        assert_eq!(pool.xrun_count(), 0);
        assert_eq!(pool.submission_watermark_for_test(), 0);
        assert!(pool.state_lease.is_none());

        for _ in 0..1_000_000 {
            if pool.poll_quiescent() {
                break;
            }
            thread::yield_now();
        }
        assert!(pool.is_quiescent());
    }

    #[test]
    fn m4_previous_fallback_requires_matching_block_geometry() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut full = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut full));
        assert!(full.iter().any(|sample| *sample != 0.0));

        pool.force_next_miss_for_test();
        let mut short = [1.0; 8];
        assert!(pool.try_render(&graph, 8, 8, 0, &mut short));
        assert_eq!(short, [0.0; 8]);
    }

    #[test]
    fn m4_worker_generation_mismatch_is_rendered_by_callback_thread() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 100_000_000, 5_000_000),
        )
        .unwrap();
        // A mismatching worker claims nothing; the callback thread renders the graph it
        // actually adopted, exactly as the serial renderer would.
        let serial = test_graph(4);
        let mut previous = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut previous));
        assert!(previous.iter().any(|sample| *sample != 0.0));
        pool.force_next_generation_mismatch_for_test();
        let mut output = [9.0; 16];
        assert!(pool.try_render(&graph, 8, 8, 0, &mut output));
        let mut expected = [0.0; 16];
        serial.render_offline_block(8, &mut expected);
        assert_eq!(output.map(f32::to_bits), expected.map(f32::to_bits));
        assert_eq!(pool.xrun_count(), 0);
    }

    #[test]
    fn m4_worker_only_generation_mismatch_cancels_and_reuses_only_matching_block() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        pool.set_rt_participation_for_test(false);
        let mut previous = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut previous));
        assert!(previous.iter().any(|sample| *sample != 0.0));
        pool.force_next_generation_mismatch_for_test();
        let mut output = [9.0; 16];
        assert!(pool.try_render(&graph, 8, 8, 0, &mut output));
        assert_eq!(output, previous);
        assert_eq!(pool.xrun_count(), 1);
        assert_eq!(pool.rt_rendered_track_count(), 0);
        assert!(pool.is_quiescent());
    }

    #[test]
    fn m4_generation_failure_never_reuses_previous_transport_epoch() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut previous = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut previous));
        assert!(previous.iter().any(|sample| *sample != 0.0));

        // A real transport discontinuity: the epoch-0 block is never a fallback.
        pool.force_next_miss_for_test();
        let mut output = [1.0; 16];
        assert!(pool.try_render(&graph, 8, 8, 1, &mut output));
        assert_eq!(output, [0.0; 16]);
    }

    #[test]
    fn m4_generation_failure_never_reuses_previous_graph_generation() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut output = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut output));
        assert!(output.iter().any(|sample| *sample != 0.0));
        let next_graph = test_graph_generation(4, 2);
        output.fill(9.0);
        // The published graph still has generation 1. Workers reject it; the callback
        // thread renders generation 2 itself and generation-1 audio is never reused.
        assert!(pool.try_render(&next_graph, 8, 8, 0, &mut output));
        let mut expected = [0.0; 16];
        test_graph_generation(4, 2).render_offline_block(8, &mut expected);
        assert_eq!(output.map(f32::to_bits), expected.map(f32::to_bits));
        assert_eq!(pool.xrun_count(), 0);
    }

    #[test]
    fn m4_pool_callback_has_no_alloc_or_free_and_audit_detects_both() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(4);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut output = [0.0; 16];

        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            assert!(pool.try_render(&graph, 0, 0, 0, &mut output));
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);

        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            let allocation = Vec::<u8>::with_capacity(32);
            drop(allocation);
        });
        assert!(assert_no_alloc::violation_count() >= 2);
    }

    #[test]
    fn m4_drop_does_not_turn_a_parked_idle_worker_into_a_fresh_claim() {
        let _budget_scope = test_budget_scope();
        use std::sync::mpsc;

        let graph = test_graph_with_stateful_builtin(4);
        let serial = test_graph_with_stateful_builtin(4);
        let repeated_old = test_graph_with_stateful_builtin(4);
        assert!(graph.can_render_static_tracks_parallel());
        assert!(serial.can_render_static_tracks_parallel());
        assert!(repeated_old.can_render_static_tracks_parallel());
        let mut expected_first = [0.0; 16];
        let mut expected_next = [0.0; 16];
        serial.render_offline_block(0, &mut expected_first);
        serial.render_offline_block(8, &mut expected_next);
        let mut repeated_first = [0.0; 16];
        let mut repeated_next = [0.0; 16];
        repeated_old.render_offline_block(0, &mut repeated_first);
        repeated_old.render_offline_block(0, &mut repeated_first);
        repeated_old.render_offline_block(8, &mut repeated_next);
        assert!(expected_first.iter().all(|sample| sample.is_finite()));
        assert!(expected_first.iter().any(|sample| *sample != 0.0));
        assert!(expected_next.iter().any(|sample| *sample != 0.0));
        assert_ne!(
            expected_next.map(f32::to_bits),
            repeated_next.map(f32::to_bits),
            "repeating the old block must advance built-in delay state"
        );
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 50_000_000),
        )
        .unwrap();
        let mut first = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut first));
        assert_eq!(first.map(f32::to_bits), expected_first.map(f32::to_bits));
        let first_sequence = pool.submission_watermark_for_test();
        for _ in 0..1_000_000 {
            if pool.poll_quiescent() {
                break;
            }
            thread::yield_now();
        }
        assert!(pool.is_complete(first_sequence));
        assert!(pool.poll_quiescent());
        assert!(pool.state_lease.is_none());

        let control = Arc::clone(&pool.control);
        struct PauseRelease(Arc<WorkerControl>);
        impl Drop for PauseRelease {
            fn drop(&mut self) {
                self.0.test_release_seq_load.store(true, Ordering::Release);
                self.0
                    .test_pause_before_seq_load
                    .store(false, Ordering::Release);
            }
        }
        let _pause_release = PauseRelease(Arc::clone(&control));
        let baseline_claims = control.test_candidate_claim_count.load(Ordering::Acquire);
        let fake_sequence = control.publish_seq.load(Ordering::Acquire).wrapping_add(2);
        control
            .test_candidate_claim_seq
            .store(fake_sequence, Ordering::Release);
        control
            .test_release_seq_load
            .store(false, Ordering::Release);
        control.test_paused_workers.store(0, Ordering::Release);
        control
            .test_pause_before_seq_load
            .store(true, Ordering::Release);
        // Parked workers only reach the pause point after a wake.
        for worker in control.threads.get().unwrap().iter() {
            worker.unpark();
        }
        let pause_deadline = Instant::now() + Duration::from_secs(2);
        while control.test_paused_workers.load(Ordering::Acquire) < control.worker_count
            && Instant::now() < pause_deadline
        {
            thread::yield_now();
        }
        assert_eq!(
            control.test_paused_workers.load(Ordering::Acquire),
            control.worker_count
        );
        assert!(pool.state_lease.is_none());
        // Snapshot only once every worker sits at the pause point (loop top, before the
        // sequence load): any visit of the already-exhausted job that a delayed or
        // chained-woken worker had in flight has then finished, so the snapshot is the
        // complete pre-shutdown state rather than a timing guess.
        let old_completed = control.finished_tracks.load(Ordering::Acquire);
        let old_metadata = [
            control.graph_generation.load(Ordering::Acquire),
            control.timeline_start.load(Ordering::Acquire),
            control.frames.load(Ordering::Acquire) as u64,
            control.tracks.load(Ordering::Acquire) as u64,
        ];
        let old_done: [u64; MAX_PRESTARTED_WORKERS] = std::array::from_fn(|i| {
            control
                .worker_done_seq
                .get(i)
                .map_or(0, |done| done.load(Ordering::Acquire))
        });
        let old_scratch: Vec<Vec<u32>> = control
            .scratch
            .iter()
            .map(|track| {
                track
                    .iter()
                    .map(|sample| sample.load(Ordering::Acquire))
                    .collect()
            })
            .collect();

        let (done_tx, done_rx) = mpsc::channel();
        let drop_thread = thread::spawn(move || {
            drop(pool);
            let _ = done_tx.send(());
        });
        let drop_returned = done_rx.recv_timeout(Duration::from_secs(1)).is_ok();
        control.test_release_seq_load.store(true, Ordering::Release);
        control
            .test_pause_before_seq_load
            .store(false, Ordering::Release);
        let joined = drop_thread.join();
        let retirement_deadline = Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&control) != 2 && Instant::now() < retirement_deadline {
            thread::yield_now();
        }
        let observed_claims = control.test_candidate_claim_count.load(Ordering::Acquire);
        let observed_completed = control.finished_tracks.load(Ordering::Acquire);
        let observed_done: [u64; MAX_PRESTARTED_WORKERS] = std::array::from_fn(|i| {
            control
                .worker_done_seq
                .get(i)
                .map_or(0, |done| done.load(Ordering::Acquire))
        });
        let observed_scratch: Vec<Vec<u32>> = control
            .scratch
            .iter()
            .map(|track| {
                track
                    .iter()
                    .map(|sample| sample.load(Ordering::Acquire))
                    .collect()
            })
            .collect();
        let mut actual = [0.0; 16];
        graph.render_offline_block(8, &mut actual);
        let actual_bits_match = actual.map(f32::to_bits) == expected_next.map(f32::to_bits);
        eprintln!(
            "idle_shutdown_evidence={{\"claims_before\":{baseline_claims},\"claims_after\":{observed_claims},\"completed_before\":{old_completed},\"completed_after\":{observed_completed},\"worker_retired\":{},\"dsp_next_bits_match\":{actual_bits_match}}}",
            Arc::strong_count(&control) == 2,
        );
        assert!(drop_returned, "Drop exceeded its bounded wait");
        assert!(joined.is_ok());
        assert_eq!(Arc::strong_count(&control), 2, "worker did not retire");
        assert_eq!(
            observed_claims, baseline_claims,
            "shutdown created a fresh worker claim"
        );
        assert_eq!(
            observed_completed, old_completed,
            "shutdown replayed old work"
        );
        assert_eq!(
            observed_done, old_done,
            "shutdown changed completed-job markers"
        );
        assert_eq!(
            observed_scratch, old_scratch,
            "shutdown rewrote worker scratch"
        );
        assert_eq!(control.publish_seq.load(Ordering::Acquire), first_sequence);
        assert_eq!(
            [
                control.graph_generation.load(Ordering::Acquire),
                control.timeline_start.load(Ordering::Acquire),
                control.frames.load(Ordering::Acquire) as u64,
                control.tracks.load(Ordering::Acquire) as u64,
            ],
            old_metadata,
            "shutdown changed published job metadata"
        );
        assert!(actual.iter().all(|sample| sample.is_finite()));
        assert!(actual.iter().any(|sample| *sample != 0.0));
        assert!(actual_bits_match, "shutdown changed the next DSP block");
        assert_ne!(
            actual.map(f32::to_bits),
            repeated_next.map(f32::to_bits),
            "replaying the old block must advance the built-in EQ state"
        );
    }

    #[test]
    fn m4_healthy_shutdown_and_recreate_matches_serial_full_bits() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph_with_stateful_builtin(4);
        let serial = test_graph_with_stateful_builtin(4);
        assert!(graph.can_render_static_tracks_parallel());
        assert!(serial.can_render_static_tracks_parallel());
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 50_000_000),
        )
        .unwrap();
        let mut first = [0.0; 16];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            assert!(pool.try_render(&graph, 0, 0, 0, &mut first));
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let mut expected_first = [0.0; 16];
        serial.render_offline_block(0, &mut expected_first);
        assert_eq!(first.map(f32::to_bits), expected_first.map(f32::to_bits));
        assert!(first.iter().all(|sample| sample.is_finite()));
        assert!(first.iter().any(|sample| *sample != 0.0));
        for _ in 0..1_000_000 {
            if pool.poll_quiescent() {
                break;
            }
            thread::yield_now();
        }
        assert!(pool.poll_quiescent());
        drop(pool);

        let mut recreated = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(2, 100_000_000, 50_000_000),
        )
        .unwrap();
        let mut actual = [0.0; 16];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            assert!(recreated.try_render(&graph, 8, 8, 0, &mut actual));
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let mut expected = [0.0; 16];
        serial.render_offline_block(8, &mut expected);
        assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
        assert!(actual.iter().any(|sample| *sample != 0.0));
    }

    #[test]
    fn m4_drop_returns_while_claimed_job_is_stalled_and_reaper_retains_lease() {
        let _budget_scope = test_budget_scope();
        use std::sync::mpsc;

        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 100_000_000, 5_000_000),
        )
        .unwrap();
        pool.stall_claimed_for_test(true);
        pool.rt_claims_wait_for_stalled_worker_for_test = true;
        let control = Arc::clone(&pool.control);
        struct ReleaseOnDrop(Arc<WorkerControl>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                self.0.test_stall_claimed.store(false, Ordering::Release);
            }
        }
        let _release_guard = ReleaseOnDrop(Arc::clone(&control));
        let mut output = [0.0; 16];
        assert!(pool.try_render(&graph, 0, 0, 0, &mut output));
        let sequence = pool.submission_watermark_for_test();
        for _ in 0..1_000_000 {
            if pool.worker_claimed_for_test(sequence) {
                break;
            }
            thread::yield_now();
        }
        assert!(pool.worker_claimed_for_test(sequence));
        assert!(pool.state_lease.is_some());
        assert!(!graph.state_is_quiescent());
        let mut stalled_output = [1.0; 16];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            assert!(pool.try_render(&graph, 8, 8, 0, &mut stalled_output));
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(stalled_output, [0.0; 16]);
        assert!(
            DeadlineWorkerPool::new(
                Arc::clone(&current),
                WorkerPoolConfig::new(8, 8, 8, 1_000_000),
            )
            .is_none()
        );
        let (done_tx, done_rx) = mpsc::channel();
        let drop_thread = thread::spawn(move || {
            drop(pool);
            let _ = done_tx.send(());
        });
        let returned = done_rx.recv_timeout(Duration::from_secs(1)).is_ok();
        let lease_retained_after_drop = !graph.state_is_quiescent();
        let budget_retained_after_drop = PROCESS_BUDGET.lock().unwrap().workers != 0;
        control.test_stall_claimed.store(false, Ordering::Release);
        let joined = drop_thread.join();
        assert!(returned, "pool Drop blocked on a stalled worker");
        assert!(
            lease_retained_after_drop,
            "Drop released live DSP authority"
        );
        assert!(
            budget_retained_after_drop,
            "Drop released quarantined resource permits"
        );
        assert!(joined.is_ok());
        for _ in 0..1_000_000 {
            if graph.state_is_quiescent() {
                break;
            }
            thread::yield_now();
        }
        assert!(graph.state_is_quiescent());
        assert_eq!(control.worker_done_seq[0].load(Ordering::Acquire), sequence);
        // The reaper releases the resource permits after the DSP lease, so a
        // quiescent graph does not yet mean that all eight workers are available.
        let deadline = Instant::now() + Duration::from_secs(2);
        while PROCESS_BUDGET.lock().unwrap().workers != 0 && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(PROCESS_BUDGET.lock().unwrap().workers, 0);
        assert!(
            DeadlineWorkerPool::new(
                Arc::clone(&current),
                WorkerPoolConfig::new(8, 8, 8, 1_000_000),
            )
            .is_some()
        );
    }

    #[test]
    fn m4_spawn_cleanup_precedes_panicking_diagnostic() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        FAIL_WORKER_SPAWN_AT.store(1, Ordering::Relaxed);
        PANIC_SPAWN_DIAGNOSTIC.store(true, Ordering::Relaxed);
        RELEASE_FAILED_SPAWN_WORKER.store(false, Ordering::Release);
        PARK_FAILED_SPAWN_WORKER.store(true, Ordering::Release);
        struct ReleaseSpawnPause;
        impl Drop for ReleaseSpawnPause {
            fn drop(&mut self) {
                RELEASE_FAILED_SPAWN_WORKER.store(true, Ordering::Release);
                PARK_FAILED_SPAWN_WORKER.store(false, Ordering::Release);
                FAIL_WORKER_SPAWN_AT.store(usize::MAX, Ordering::Relaxed);
                PANIC_SPAWN_DIAGNOSTIC.store(false, Ordering::Relaxed);
            }
        }
        let _release_spawn_pause = ReleaseSpawnPause;
        let constructor = thread::spawn({
            let current = Arc::clone(&current);
            move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    DeadlineWorkerPool::new(current, budgeted_config(2, 100_000_000, 5_000_000))
                }))
            }
        });
        let control_deadline = Instant::now() + Duration::from_secs(2);
        let control = loop {
            if let Some(control) = FAILED_SPAWN_CONTROL
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .cloned()
            {
                break control;
            }
            assert!(
                Instant::now() < control_deadline,
                "constructor did not publish test control"
            );
            thread::yield_now();
        };
        let pause_deadline = Instant::now() + Duration::from_secs(2);
        while control.test_paused_workers.load(Ordering::Acquire) == 0
            && Instant::now() < pause_deadline
        {
            thread::yield_now();
        }
        let parked = control.test_paused_workers.load(Ordering::Acquire) == 1;
        let outcome = constructor.join();
        let fake_sequence = 2;
        control
            .test_candidate_claim_seq
            .store(fake_sequence, Ordering::Release);
        control.test_release_seq_load.store(true, Ordering::Release);
        control
            .test_pause_before_seq_load
            .store(false, Ordering::Release);
        RELEASE_FAILED_SPAWN_WORKER.store(true, Ordering::Release);
        PARK_FAILED_SPAWN_WORKER.store(false, Ordering::Release);
        FAIL_WORKER_SPAWN_AT.store(usize::MAX, Ordering::Relaxed);
        PANIC_SPAWN_DIAGNOSTIC.store(false, Ordering::Relaxed);
        let owned_control = FAILED_SPAWN_CONTROL.lock().unwrap().take().unwrap();
        drop(control);
        let control = owned_control;
        let shutdown_before_diagnostic = control.shutdown.load(Ordering::Acquire);
        let cleanup_deadline = Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&control) != 1 && Instant::now() < cleanup_deadline {
            thread::yield_now();
        }
        let claims = control.test_candidate_claim_count.load(Ordering::Acquire);
        let completed = control.finished_tracks.load(Ordering::Acquire);
        let metadata = [
            control.graph_generation.load(Ordering::Acquire),
            control.timeline_start.load(Ordering::Acquire),
            control.frames.load(Ordering::Acquire) as u64,
            control.tracks.load(Ordering::Acquire) as u64,
        ];
        assert!(
            parked,
            "started worker did not park before injected spawn cleanup"
        );
        assert!(outcome.is_ok());
        assert!(outcome.unwrap().is_err());
        assert!(shutdown_before_diagnostic);
        assert_eq!(control.worker_done_seq[0].load(Ordering::Acquire), 0);
        assert_eq!(claims, 0, "partial startup shutdown created a worker claim");
        assert_eq!(completed, 0, "partial startup worker ran a job");
        assert_eq!(
            metadata, [0; 4],
            "partial startup touched unpublished job metadata"
        );
        assert_eq!(control.publish_seq.load(Ordering::Acquire), 0);
        assert_eq!(
            Arc::strong_count(&control),
            1,
            "partial-start worker did not retire"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&current) != 1 && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(Arc::strong_count(&current), 1);
    }

    #[test]
    fn m4_setup_crossing_absolute_cutoff_never_acquires_or_publishes() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 10_000_000, 5_000_000),
        )
        .unwrap();
        pool.before_admission_for_test = Some(|| thread::sleep(Duration::from_millis(15)));
        let mut output = [9.0; 16];
        assert!(
            !pool.try_render_with_callback_start(&graph, 0, 0, 0, &mut output, Instant::now(),)
        );
        assert_eq!(output, [9.0; 16]);
        assert_eq!(pool.xrun_count(), 0);
        assert_eq!(pool.submission_watermark_for_test(), 0);
        assert!(pool.state_lease.is_none());
        assert!(graph.state_is_quiescent());
    }

    #[test]
    fn m4_odd_stereo_output_is_fully_silenced_without_submission() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let graph = current.get();
        let mut pool = DeadlineWorkerPool::new(
            Arc::clone(&current),
            budgeted_config(1, 100_000_000, 5_000_000),
        )
        .unwrap();
        let mut output = [9.0; 3];
        assert!(pool.try_render_with_callback_start(&graph, 0, 0, 0, &mut output, Instant::now(),));
        assert_eq!(output, [0.0; 3]);
        assert_eq!(pool.submission_watermark_for_test(), 0);
    }

    #[test]
    fn m4_small_graph_threshold_returns_to_serial_path() {
        let _budget_scope = test_budget_scope();
        let graph = test_graph(2);
        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let config = budgeted_config(2, 100_000_000, 5_000_000).with_serial_track_threshold(2);
        let mut pool = DeadlineWorkerPool::new(Arc::clone(&current), config).unwrap();
        let mut output = [0.0; 16];
        assert!(!pool.try_render(&graph, 0, 0, 0, &mut output));
        assert_eq!(pool.submission_watermark_for_test(), 0);
    }

    #[test]
    fn m4_invalid_or_unbounded_pool_configuration_fails_closed() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let malformed = WorkerPoolConfig {
            callback_budget: Some(CallbackBudget {
                callback_ns: 10_000,
                downstream_reserve_ns: 1_000,
                adoption_window_ns: 9_999,
                provenance: BudgetProvenance::Configured,
            }),
            ..WorkerPoolConfig::new(2, 8, 8, 1_000)
        };
        assert!(DeadlineWorkerPool::new(Arc::clone(&current), malformed).is_none());
        assert!(
            DeadlineWorkerPool::new(Arc::clone(&current), WorkerPoolConfig::new(9, 8, 8, 1_000))
                .is_none()
        );
        assert!(
            DeadlineWorkerPool::new(
                Arc::clone(&current),
                WorkerPoolConfig::new(2, usize::MAX, 8, 1_000)
            )
            .is_none()
        );
        assert!(
            DeadlineWorkerPool::new(
                Arc::clone(&current),
                WorkerPoolConfig::new(2, 8, usize::MAX, 1_000)
            )
            .is_none()
        );
    }

    struct InjectedSchedulingProvider {
        report: SchedulingReport,
        restore_count: Arc<AtomicUsize>,
        wrong_thread: Arc<AtomicBool>,
        request_thread: Arc<Mutex<Option<thread::ThreadId>>>,
        restore_error: Option<u32>,
    }
    struct InjectedSchedulingGuard {
        restore_count: Arc<AtomicUsize>,
        wrong_thread: Arc<AtomicBool>,
        owner: thread::ThreadId,
        restore_error: Option<u32>,
    }
    impl SchedulingGuard for InjectedSchedulingGuard {
        fn restore(&mut self) -> Result<(), RestorationFailure> {
            if thread::current().id() != self.owner {
                self.wrong_thread.store(true, Ordering::Release);
            }
            self.restore_count.fetch_add(1, Ordering::AcqRel);
            self.restore_error
                .map_or(Ok(()), |status| Err(RestorationFailure::Native(status)))
        }
        fn finish(mut self: Box<Self>) -> Result<(), RestorationFailure> {
            if self.restore_error.is_some() {
                self.restore()
            } else {
                Ok(())
            }
        }
    }
    impl SchedulingProvider for InjectedSchedulingProvider {
        fn request(&self, _level: SchedulingLevel) -> SchedulingApplication {
            *self.request_thread.lock().unwrap() = Some(thread::current().id());
            let guard = (self.report.reason == SchedulingReason::Applied).then(|| {
                Box::new(InjectedSchedulingGuard {
                    restore_count: Arc::clone(&self.restore_count),
                    wrong_thread: Arc::clone(&self.wrong_thread),
                    owner: thread::current().id(),
                    restore_error: self.restore_error,
                }) as Box<dyn SchedulingGuard>
            });
            SchedulingApplication {
                report: self.report,
                guard,
            }
        }
    }

    #[test]
    fn m4_injected_scheduler_reports_startup_and_restores_on_worker_exit_only() {
        let _budget_scope = test_budget_scope();
        let scenarios = [
            (
                SchedulingReason::Applied,
                ApiInvocationStatus::ReadbackConfirmed,
                RestorationStatus::Pending,
                Some(SchedulingLevel::MacOsUserInteractive),
            ),
            (
                SchedulingReason::PermissionDenied,
                ApiInvocationStatus::Invoked,
                RestorationStatus::NotRequired,
                None,
            ),
            (
                SchedulingReason::NativeFailure,
                ApiInvocationStatus::Invoked,
                RestorationStatus::NotRequired,
                None,
            ),
            (
                SchedulingReason::Applied,
                ApiInvocationStatus::ReadbackConfirmed,
                RestorationStatus::Pending,
                Some(SchedulingLevel::MacOsUserInteractive),
            ),
        ];
        for (scenario_index, (reason, api_invocation, expected_restoration, effective)) in
            scenarios.into_iter().enumerate()
        {
            let (mut main_collector, current) = shared_graph(test_graph(4));
            main_collector.collect();
            let restore_count = Arc::new(AtomicUsize::new(0));
            let wrong_thread = Arc::new(AtomicBool::new(false));
            let request_thread = Arc::new(Mutex::new(None));
            let provider = Arc::new(InjectedSchedulingProvider {
                report: SchedulingReport {
                    requested: Some(SchedulingLevel::MacOsUserInteractive),
                    effective,
                    reason,
                    api_invocation,
                    native_error: (reason == SchedulingReason::NativeFailure).then_some(5),
                    restoration: expected_restoration,
                    restoration_error: None,
                },
                restore_count: Arc::clone(&restore_count),
                wrong_thread: Arc::clone(&wrong_thread),
                request_thread: Arc::clone(&request_thread),
                restore_error: (scenario_index == 3).then_some(5),
            });
            let config = budgeted_config(1, 100_000_000, 5_000_000)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive);
            let pool =
                DeadlineWorkerPool::new_with_provider(Arc::clone(&current), config, provider)
                    .unwrap();
            let main_thread = thread::current().id();
            let deadline = Instant::now() + Duration::from_secs(1);
            let report = loop {
                if let Some(report) = pool.worker_scheduling_report(0) {
                    break report;
                }
                assert!(
                    Instant::now() < deadline,
                    "worker did not publish provider result"
                );
                thread::yield_now();
            };
            assert_eq!(report.reason, reason);
            assert_eq!(report.api_invocation, api_invocation);
            assert_eq!(report.restoration, expected_restoration);
            assert_ne!(*request_thread.lock().unwrap(), Some(main_thread));
            assert_eq!(restore_count.load(Ordering::Acquire), 0);
            let diagnostics = pool.scheduling_diagnostics();
            drop(pool);
            main_collector.collect();
            let final_report = diagnostics.worker_report(0).unwrap();
            if reason == SchedulingReason::Applied {
                assert_eq!(
                    restore_count.load(Ordering::Acquire),
                    if scenario_index == 3 { 2 } else { 1 }
                );
                if scenario_index == 3 {
                    assert_eq!(final_report.restoration, RestorationStatus::Failed);
                    assert_eq!(final_report.restoration_error, Some(5));
                } else {
                    assert_eq!(final_report.restoration, RestorationStatus::Restored);
                    assert_eq!(
                        final_report.effective, None,
                        "effective mode must clear after restoration"
                    );
                }
                assert!(!wrong_thread.load(Ordering::Acquire));
            } else {
                assert_eq!(restore_count.load(Ordering::Acquire), 0);
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn m4_default_provider_explicitly_reports_unavailable_until_native_registration() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let config = budgeted_config(1, 100_000_000, 5_000_000)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive);
        let pool = DeadlineWorkerPool::new(Arc::clone(&current), config).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let report = loop {
            if let Some(report) = pool.worker_scheduling_report(0) {
                break report;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        assert_eq!(report.reason, SchedulingReason::ProviderUnavailable);
        assert_eq!(report.api_invocation, ApiInvocationStatus::NotInvoked);
        assert_eq!(
            pool.worker_scheduling_result(0),
            Some(SchedulingResult::Unsupported)
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn m4_worker_exposes_the_real_os_scheduling_result() {
        let _budget_scope = test_budget_scope();
        let (_collector, current) = shared_graph(test_graph(4));
        let config = budgeted_config(2, 100_000_000, 5_000_000)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive);
        let pool = DeadlineWorkerPool::new(Arc::clone(&current), config).unwrap();
        let mut results = [None, None];
        for _ in 0..1_000_000 {
            results = [
                pool.worker_scheduling_result(0),
                pool.worker_scheduling_result(1),
            ];
            if results.iter().all(Option::is_some) {
                break;
            }
            thread::yield_now();
        }
        assert_eq!(results, [Some(SchedulingResult::Unsupported); 2]);
    }

    #[test]
    fn m4_debug_profile_small_graph_serial_worker_break_even_measurement() {
        let _budget_scope = test_budget_scope();
        const ITERATIONS: usize = 256;
        const FRAMES: usize = 8;
        let graph = test_graph(2);
        let mut serial_output = [0.0; FRAMES * 2];
        let serial_start = Instant::now();
        for _ in 0..ITERATIONS {
            graph.render_offline_block(0, &mut serial_output);
            std::hint::black_box(serial_output);
        }
        let serial_ns = serial_start.elapsed().as_nanos();

        let (_collector, current) = shared_graph(graph);
        let graph = current.get();
        let mut measurements = [0_u128; 3];
        for (offset, workers) in [1_usize, 2, 4].into_iter().enumerate() {
            let mut pool = DeadlineWorkerPool::new(
                Arc::clone(&current),
                budgeted_config(workers, 10_000_000_000, 10_000_000),
            )
            .unwrap();
            let mut output = [0.0; FRAMES * 2];
            let _ = pool.try_render(&graph, 0, 0, 0, &mut output);
            let start = Instant::now();
            for _ in 0..ITERATIONS {
                let _ = pool.try_render(&graph, 0, 0, 0, &mut output);
                std::hint::black_box(output);
            }
            measurements[offset] = start.elapsed().as_nanos();
        }
        eprintln!(
            "M4 debug profile: os={}, arch={}, sample_rate=48000, frames={}, tracks=2, iterations={}, serial_ns={}, workers_1_ns={}, workers_2_ns={}, workers_4_ns={}, worker_pool_api=entry_relative",
            std::env::consts::OS,
            std::env::consts::ARCH,
            FRAMES,
            ITERATIONS,
            serial_ns,
            measurements[0],
            measurements[1],
            measurements[2]
        );
    }
}
