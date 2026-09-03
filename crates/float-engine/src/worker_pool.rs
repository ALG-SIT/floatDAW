//! Deadline-aware static-track worker pool for RT graph rendering.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use basedrop::SharedCell;

use crate::CompiledGraph;

/// Configuration for opt-in deadline-aware static-track rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerPoolConfig {
    /// Number of pre-spawned worker threads.
    pub workers: usize,
    /// Maximum callback frame count covered by preallocated scratch.
    pub max_frames: usize,
    /// Maximum compiled graph tracks covered by preallocated scratch/job slots.
    pub max_tracks: usize,
    /// RT-side spin iterations before treating a block as a missed deadline.
    pub deadline_spin_limit: usize,
}

impl WorkerPoolConfig {
    /// Creates a configuration with fixed preallocation bounds.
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
        }
    }
}

struct WorkerControl {
    shutdown: AtomicBool,
    publish_seq: AtomicU64,
    graph_generation: AtomicU64,
    timeline_start: AtomicU64,
    frames: AtomicUsize,
    tracks: AtomicUsize,
    completed_workers: AtomicUsize,
    /// Sequence a worker last reported a graph-generation mismatch for.
    ///
    /// Keyed by sequence rather than a bare flag: a worker left behind by a missed
    /// deadline finishes after the next block has already been published, and a bare
    /// flag let that straggler condemn a block it never worked on.
    render_failed_seq: AtomicU64,
    worker_done_seq: Vec<AtomicU64>,
    scratch: Vec<Vec<AtomicU32>>,
    previous: Vec<AtomicU32>,
    worker_count: usize,
    max_frames: usize,
    max_tracks: usize,
}

/// Preallocated worker pool used only by the owning `RtProcessor`.
pub struct DeadlineWorkerPool {
    current: Arc<SharedCell<CompiledGraph>>,
    control: Arc<WorkerControl>,
    handles: Vec<JoinHandle<()>>,
    next_seq: u64,
    last_published_seq: u64,
    xrun_count: u64,
    deadline_spin_limit: usize,
    force_next_miss_for_test: bool,
    force_next_generation_mismatch_for_test: bool,
}

impl DeadlineWorkerPool {
    pub(crate) fn new(
        current: Arc<SharedCell<CompiledGraph>>,
        config: WorkerPoolConfig,
    ) -> Option<Self> {
        if config.workers == 0 || config.max_frames == 0 || config.max_tracks == 0 {
            return None;
        }
        let scratch_samples = config.max_frames.saturating_mul(2);
        let mut scratch = Vec::with_capacity(config.max_tracks);
        for _ in 0..config.max_tracks {
            let mut track = Vec::with_capacity(scratch_samples);
            for _ in 0..scratch_samples {
                track.push(AtomicU32::new(0));
            }
            scratch.push(track);
        }
        let mut worker_done_seq = Vec::with_capacity(config.workers);
        for _ in 0..config.workers {
            worker_done_seq.push(AtomicU64::new(0));
        }
        let mut previous = Vec::with_capacity(scratch_samples);
        for _ in 0..scratch_samples {
            previous.push(AtomicU32::new(0));
        }
        let control = Arc::new(WorkerControl {
            shutdown: AtomicBool::new(false),
            publish_seq: AtomicU64::new(0),
            graph_generation: AtomicU64::new(0),
            timeline_start: AtomicU64::new(0),
            frames: AtomicUsize::new(0),
            tracks: AtomicUsize::new(0),
            completed_workers: AtomicUsize::new(0),
            render_failed_seq: AtomicU64::new(0),
            worker_done_seq,
            scratch,
            previous,
            worker_count: config.workers,
            max_frames: config.max_frames,
            max_tracks: config.max_tracks,
        });
        let mut handles = Vec::with_capacity(config.workers);
        for worker_index in 0..config.workers {
            let worker_current = Arc::clone(&current);
            let worker_control = Arc::clone(&control);
            handles.push(thread::spawn(move || {
                worker_loop(worker_index, worker_current, worker_control);
            }));
        }
        Some(Self {
            current,
            control,
            handles,
            next_seq: 2,
            last_published_seq: 0,
            xrun_count: 0,
            deadline_spin_limit: config.deadline_spin_limit,
            force_next_miss_for_test: false,
            force_next_generation_mismatch_for_test: false,
        })
    }

    pub(crate) fn try_render(
        &mut self,
        graph: &CompiledGraph,
        timeline_start: u64,
        output: &mut [f32],
    ) -> bool {
        let frames = output.len() / 2;
        let tracks = graph.parallel_track_count();
        if frames == 0
            || frames > self.control.max_frames
            || tracks == 0
            || tracks > self.control.max_tracks
            || !graph.can_render_static_tracks_parallel()
        {
            return false;
        }
        if self.last_published_seq != 0 && !self.is_complete(self.last_published_seq) {
            self.copy_previous(output);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(2).max(2);
        let graph_generation = if self.force_next_generation_mismatch_for_test {
            self.force_next_generation_mismatch_for_test = false;
            graph.generation().wrapping_add(1)
        } else {
            graph.generation()
        };
        self.control.publish_seq.store(seq | 1, Ordering::Relaxed);
        self.control
            .graph_generation
            .store(graph_generation, Ordering::Relaxed);
        self.control
            .timeline_start
            .store(timeline_start, Ordering::Relaxed);
        self.control.frames.store(frames, Ordering::Relaxed);
        self.control.tracks.store(tracks, Ordering::Relaxed);
        self.control.completed_workers.store(0, Ordering::Relaxed);
        for done in &self.control.worker_done_seq {
            done.store(0, Ordering::Relaxed);
        }
        self.control.publish_seq.store(seq, Ordering::Release);
        self.last_published_seq = seq;

        if self.force_next_miss_for_test {
            self.force_next_miss_for_test = false;
            self.copy_previous(output);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        }

        let mut spins = 0;
        while !self.is_complete(seq) {
            if spins >= self.deadline_spin_limit {
                self.copy_previous(output);
                self.xrun_count = self.xrun_count.saturating_add(1);
                return true;
            }
            spins += 1;
            std::hint::spin_loop();
        }
        if self.control.render_failed_seq.load(Ordering::Relaxed) == seq {
            self.copy_previous(output);
            self.xrun_count = self.xrun_count.saturating_add(1);
            return true;
        }
        self.mix_scratch_to_output(tracks, frames, output);
        self.store_previous(output);
        true
    }

    /// Returns worker-pool deadline misses that fell back to the previous complete block.
    pub const fn xrun_count(&self) -> u64 {
        self.xrun_count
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

    fn is_complete(&self, seq: u64) -> bool {
        self.control.completed_workers.load(Ordering::Acquire) == self.control.worker_count
            && self
                .control
                .worker_done_seq
                .iter()
                .all(|done| done.load(Ordering::Acquire) == seq)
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

    fn store_previous(&self, output: &[f32]) {
        for (slot, sample) in self.control.previous.iter().zip(output.iter()) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
        }
    }

    fn copy_previous(&self, output: &mut [f32]) {
        for (sample, slot) in output.iter_mut().zip(self.control.previous.iter()) {
            *sample = f32::from_bits(slot.load(Ordering::Relaxed));
        }
    }
}

impl Drop for DeadlineWorkerPool {
    fn drop(&mut self) {
        self.control.shutdown.store(true, Ordering::Release);
        self.control.publish_seq.fetch_add(2, Ordering::AcqRel);
        while let Some(handle) = self.handles.pop() {
            let _ = handle.join();
        }
        drop(Arc::clone(&self.current));
    }
}

fn worker_loop(
    worker_index: usize,
    current: Arc<SharedCell<CompiledGraph>>,
    control: Arc<WorkerControl>,
) {
    let mut last_seq = 0;
    let mut idle_spins = 0usize;
    while !control.shutdown.load(Ordering::Acquire) {
        let seq = control.publish_seq.load(Ordering::Acquire);
        if seq == 0 || seq == last_seq || seq & 1 == 1 {
            idle_spins = idle_spins.saturating_add(1);
            if idle_spins > 1_024 {
                thread::yield_now();
                idle_spins = 0;
            } else {
                std::hint::spin_loop();
            }
            continue;
        }
        idle_spins = 0;
        // Acquiring the published sequence makes the job fields visible as one block.
        let graph_generation = control.graph_generation.load(Ordering::Relaxed);
        let timeline_start = control.timeline_start.load(Ordering::Relaxed);
        let frames = control.frames.load(Ordering::Relaxed);
        let tracks = control.tracks.load(Ordering::Relaxed);
        let graph = current.get();
        if graph.generation() == graph_generation {
            let mut track_index = worker_index;
            while track_index < tracks {
                graph.render_static_track_to_atomic(
                    track_index,
                    timeline_start,
                    frames,
                    &control.scratch[track_index],
                );
                track_index += control.worker_count;
            }
        } else {
            control.render_failed_seq.store(seq, Ordering::Relaxed);
        }
        control.worker_done_seq[worker_index].store(seq, Ordering::Release);
        control.completed_workers.fetch_add(1, Ordering::AcqRel);
        last_seq = seq;
    }
}
