//! Audited dynamic-loading boundary for external CLAP binaries.

#![deny(missing_docs)]

use std::cell::UnsafeCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
#[cfg(feature = "test-lifecycle")]
use std::sync::atomic::{AtomicU64, AtomicUsize};

use clack_extensions::latency::PluginLatency;
use clack_extensions::params::{ParamInfoBuffer, PluginParams};
use clack_extensions::state::PluginState;
use clack_host::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::prelude::*;
use clack_host::utils::Cookie;
use clap_sys::events::{clap_event_midi, clap_event_note, clap_event_param_value};
use thiserror::Error;

pub mod child;
mod scan;
pub use scan::{ClapDescriptorInfo, ClapScanFailure, scan_clap_binary};

/// Failure while loading or processing one CLAP binary.
#[derive(Debug, Error, PartialEq)]
pub enum ClapAdapterError {
    /// Clack rejected the entry, lifecycle transition, or process call.
    #[error("CLAP host error: {0}")]
    Host(String),
    /// The requested descriptor was not exported by the binary.
    #[error("CLAP plug-in {0} was not found")]
    NotFound(String),
    /// Interleaved stereo input was malformed.
    #[error("CLAP input must contain complete stereo frames")]
    InvalidAudio,
    /// A configured RT capacity was zero or could not contain the requested block.
    #[error("invalid retained CLAP capacity")]
    InvalidCapacity,
    /// Expanded timeline points exceed the preallocated event record count.
    #[error("expanded CLAP event count {required} exceeds capacity {capacity}")]
    ExpandedEventCapacity {
        /// Number of records after expansion.
        required: usize,
        /// Number of records allocated for the processor.
        capacity: usize,
    },
    /// A segment, curve, subspan, or arithmetic bound is invalid.
    #[error("invalid prepared CLAP parameter plan")]
    InvalidPreparedPlan,
    /// The retained CLAP processor rejected the prepared block.
    #[error("retained CLAP processor rejected the prepared block")]
    ProcessingRejected,
    /// This member still owns parameters not acknowledged by its successful process.
    #[error("retained CLAP member has unapplied parameters")]
    PendingParameterApplication,
    /// This member lost a generated/direct input not covered by a later successful batch.
    #[error("retained CLAP member has unresolved parameter input")]
    UnresolvedParameterInput,
    /// A prepared resource exceeds its declared event-plan budget.
    #[error("prepared CLAP {resource} {required} exceeds budget {capacity}")]
    EventPlanBudgetExceeded {
        /// Resource whose bound was exceeded.
        resource: &'static str,
        /// Required resource amount.
        required: usize,
        /// Configured resource limit.
        capacity: usize,
    },
}

struct FloatHostShared;

impl SharedHandler<'_> for FloatHostShared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}

struct FloatHost;

impl HostHandlers for FloatHost {
    type Shared<'a> = FloatHostShared;
    type MainThread<'a> = ();
    type AudioProcessor<'a> = ();
}

/// One sample-accurate parameter event sent to a CLAP process call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterEvent {
    /// Direct `clap_event_header.time` block offset.
    pub sample_offset: u32,
    /// Stable numeric CLAP parameter identifier.
    pub parameter_id: u32,
    /// Plain display-domain value.
    pub value: f64,
}

/// Control and process inputs for a single binary-host regression.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessConfig {
    /// Parameter values delivered through the inactive params/flush extension.
    pub flushed_parameters: Vec<(u32, f64)>,
    /// Optional state bytes loaded before activation.
    pub state: Option<Vec<u8>>,
    /// Sample-accurate parameter events delivered during processing.
    pub events: Vec<ParameterEvent>,
}

/// Audio and extension observations returned by one hosted process call.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessResult {
    /// Interleaved stereo output.
    pub audio: Vec<f32>,
    /// State saved through the CLAP state extension after processing.
    pub state: Vec<u8>,
    /// Latency reported by the CLAP latency extension.
    pub latency_samples: u32,
    /// Number of parameters reported by the CLAP params extension.
    pub parameter_count: u32,
}

/// One prevalidated parameter event for a retained processor block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetainedParameterEvent {
    /// Direct CLAP block-local sample offset.
    pub sample_offset: u32,
    /// Stable numeric CLAP parameter identifier.
    pub parameter_id: u32,
    /// Plain display-domain value.
    pub value: f64,
}

/// Curve used to expand a timeline parameter segment into CLAP value points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParameterSegmentCurve {
    /// Linear interpolation from the first to last integer sample.
    Linear,
    /// Power interpolation `t.powf(exponent)` with a finite positive exponent.
    Power {
        /// Finite positive curve exponent.
        exponent: f64,
    },
    /// Hold the start value through `start_sample - 1`, then apply `end_value`.
    Step,
}

/// One half-open block-local parameter segment `[start_sample, end_sample)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterSegment {
    /// Stable numeric CLAP parameter identifier.
    pub parameter_id: u32,
    /// Inclusive start sample within the processing block.
    pub start_sample: u32,
    /// Exclusive end sample within the processing block.
    pub end_sample: u32,
    /// Display-domain value at the start.
    pub start_value: f64,
    /// Display-domain value at the end.
    pub end_value: f64,
    /// Interpolation or step behavior.
    pub curve: ParameterSegmentCurve,
}

/// A validated boundary list describing processing subspans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedSubspan {
    /// Inclusive start frame.
    pub start_sample: u32,
    /// Exclusive end frame.
    pub end_sample: u32,
}

/// Resource limits for one immutable prepared CLAP block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventPlanBudget {
    /// Maximum parameter plus MIDI records.
    pub max_records: usize,
    /// Maximum bytes occupied by generated CLAP ABI event records.
    pub max_event_bytes: usize,
    /// Maximum subspan descriptors.
    pub max_subspans: usize,
    /// Maximum bytes occupied by subspan descriptors.
    pub max_subspan_bytes: usize,
    /// Maximum variable-size payload bytes beyond fixed CLAP event records.
    pub max_extra_bytes: usize,
    /// Maximum total bytes after record padding, subspan descriptors, and final alignment.
    pub max_total_bytes: usize,
    /// Power-of-two final payload alignment, at least 8 bytes.
    pub alignment: usize,
}

/// Converted CLAP points and immutable accounting for one prepared block.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedParameterEvents {
    events: Vec<RetainedParameterEvent>,
    frames: usize,
    midi_count: usize,
    event_bytes: usize,
    extra_bytes: usize,
    subspan_count: usize,
    subspan_wire_bytes: usize,
    total_bytes: usize,
}

impl PreparedParameterEvents {
    /// Returns the stable-time-sorted parameter events.
    pub fn events(&self) -> &[RetainedParameterEvent] {
        &self.events
    }
    /// Returns the block frame count used during preparation.
    pub fn frames(&self) -> usize {
        self.frames
    }
    /// Returns generated parameter and MIDI ABI record bytes.
    pub fn event_bytes(&self) -> usize {
        self.event_bytes
    }
    /// Returns the number of validated subspans.
    pub fn subspan_count(&self) -> usize {
        self.subspan_count
    }
    /// Returns bytes occupied by validated subspan descriptors.
    pub fn subspan_bytes(&self) -> usize {
        self.subspan_wire_bytes
    }
    /// Returns the aligned total bytes reserved by this plan.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

fn budget_check(
    resource: &'static str,
    required: usize,
    capacity: usize,
) -> Result<(), ClapAdapterError> {
    if required > capacity {
        Err(ClapAdapterError::EventPlanBudgetExceeded {
            resource,
            required,
            capacity,
        })
    } else {
        Ok(())
    }
}

fn midi_abi_bytes(event: RetainedMidiEvent) -> usize {
    match event.message {
        RetainedMidiMessage::NoteOn { .. } | RetainedMidiMessage::NoteOff { .. } => {
            std::mem::size_of::<clap_event_note>()
        }
        RetainedMidiMessage::Raw(_) => std::mem::size_of::<clap_event_midi>(),
    }
}

fn prepare_parameter_events(
    frames: usize,
    segments: &[ParameterSegment],
    subspans: &[PreparedSubspan],
    midi_events: &[RetainedMidiEvent],
    budget: EventPlanBudget,
    processor_capacity: usize,
) -> Result<PreparedParameterEvents, ClapAdapterError> {
    if budget.alignment < 8 || !budget.alignment.is_power_of_two() {
        return Err(ClapAdapterError::InvalidPreparedPlan);
    }
    if frames == 0 || frames > u32::MAX as usize || subspans.is_empty() {
        return Err(ClapAdapterError::InvalidPreparedPlan);
    }
    let mut cursor = 0_u32;
    for span in subspans {
        if span.start_sample != cursor
            || span.end_sample <= span.start_sample
            || span.end_sample as usize > frames
        {
            return Err(ClapAdapterError::InvalidPreparedPlan);
        }
        cursor = span.end_sample;
    }
    if cursor as usize != frames {
        return Err(ClapAdapterError::InvalidPreparedPlan);
    }
    budget_check("subspans", subspans.len(), budget.max_subspans)?;
    let subspan_wire_bytes =
        checked_subspan_wire_bytes(subspans.len()).ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    budget_check(
        "subspan bytes",
        subspan_wire_bytes,
        budget.max_subspan_bytes,
    )?;
    let mut required = 0_usize;
    for segment in segments {
        let start = segment.start_sample;
        let end = segment.end_sample;
        if start >= end
            || end as usize > frames
            || !segment.start_value.is_finite()
            || !segment.end_value.is_finite()
        {
            return Err(ClapAdapterError::InvalidPreparedPlan);
        }
        let added = match segment.curve {
            ParameterSegmentCurve::Power { exponent }
                if !exponent.is_finite() || exponent <= 0.0 =>
            {
                return Err(ClapAdapterError::InvalidPreparedPlan);
            }
            ParameterSegmentCurve::Step => usize::from(start > 0) + 1,
            _ => (end - start) as usize,
        };
        let boundary_points = if matches!(segment.curve, ParameterSegmentCurve::Step) {
            subspans
                .iter()
                .filter(|span| span.start_sample > start && span.start_sample < end)
                .count()
        } else {
            0
        };
        required = required
            .checked_add(added)
            .and_then(|count| count.checked_add(boundary_points))
            .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    }
    let total_records = required
        .checked_add(midi_events.len())
        .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    if total_records > processor_capacity {
        return Err(ClapAdapterError::ExpandedEventCapacity {
            required: total_records,
            capacity: processor_capacity,
        });
    }
    budget_check("records", total_records, budget.max_records)?;
    let parameter_bytes = required
        .checked_mul(std::mem::size_of::<clap_event_param_value>())
        .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    let midi_bytes = midi_events
        .iter()
        .try_fold(0_usize, |sum, event| {
            sum.checked_add(midi_abi_bytes(*event))
        })
        .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    let event_bytes = parameter_bytes
        .checked_add(midi_bytes)
        .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    budget_check("event bytes", event_bytes, budget.max_event_bytes)?;
    budget_check("extra bytes", 0, budget.max_extra_bytes)?;
    let total_bytes = checked_event_footprint(event_bytes, 0, subspans.len(), budget.alignment)
        .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
    budget_check("total bytes", total_bytes, budget.max_total_bytes)?;
    if midi_events
        .iter()
        .any(|event| event.sample_offset as usize >= frames)
        || midi_events
            .windows(2)
            .any(|pair| pair[0].sample_offset > pair[1].sample_offset)
    {
        return Err(ClapAdapterError::InvalidPreparedPlan);
    }
    let mut events = Vec::with_capacity(required);
    for segment in segments {
        let count = match segment.curve {
            ParameterSegmentCurve::Step => 0,
            _ => (segment.end_sample - segment.start_sample) as usize,
        };
        if matches!(segment.curve, ParameterSegmentCurve::Step) {
            if segment.start_sample > 0 {
                events.push(RetainedParameterEvent {
                    sample_offset: segment.start_sample - 1,
                    parameter_id: segment.parameter_id,
                    value: segment.start_value,
                });
            }
            events.push(RetainedParameterEvent {
                sample_offset: segment.start_sample,
                parameter_id: segment.parameter_id,
                value: segment.end_value,
            });
            for span in subspans.iter().filter(|span| {
                span.start_sample > segment.start_sample && span.start_sample < segment.end_sample
            }) {
                events.push(RetainedParameterEvent {
                    sample_offset: span.start_sample,
                    parameter_id: segment.parameter_id,
                    value: segment.end_value,
                });
            }
        }
        for index in 0..count {
            let t = if count <= 1 {
                0.0
            } else {
                index as f64 / (count - 1) as f64
            };
            let shaped = match segment.curve {
                ParameterSegmentCurve::Linear => t,
                ParameterSegmentCurve::Power { exponent } => t.powf(exponent),
                ParameterSegmentCurve::Step => 0.0,
            };
            let value = segment.start_value * (1.0 - shaped) + segment.end_value * shaped;
            if !value.is_finite() {
                return Err(ClapAdapterError::InvalidPreparedPlan);
            }
            events.push(RetainedParameterEvent {
                sample_offset: segment.start_sample + index as u32,
                parameter_id: segment.parameter_id,
                value,
            });
        }
    }
    events.sort_by_key(|event| event.sample_offset);
    Ok(PreparedParameterEvents {
        events,
        frames,
        midi_count: midi_events.len(),
        extra_bytes: 0,
        subspan_count: subspans.len(),
        subspan_wire_bytes,
        event_bytes,
        total_bytes,
    })
}

fn checked_event_footprint(
    record_bytes: usize,
    extra_bytes: usize,
    subspan_count: usize,
    alignment: usize,
) -> Option<usize> {
    if alignment < 8 || !alignment.is_power_of_two() {
        return None;
    }
    let subspan_bytes = subspan_count.checked_mul(64)?;
    let subspan_start = record_bytes.checked_add(extra_bytes)?.checked_add(7)? & !7;
    subspan_start
        .checked_add(subspan_bytes)?
        .checked_add(alignment - 1)
        .map(|bytes| bytes & !(alignment - 1))
}

fn checked_subspan_wire_bytes(subspan_count: usize) -> Option<usize> {
    subspan_count.checked_mul(64)
}

/// One sample-accurate MIDI note event sent to a retained CLAP process call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainedNoteEvent {
    /// Direct `clap_event_header.time` block offset.
    pub sample_offset: u32,
    /// Zero-based MIDI channel.
    pub channel: u8,
    /// MIDI key number.
    pub key: u8,
    /// MIDI velocity; ignored for note-off.
    pub velocity: u8,
    /// True for note-on and false for note-off.
    pub note_on: bool,
}

/// One sample-accurate raw MIDI 1.0 event sent to a retained CLAP process call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainedMidiEvent {
    /// Direct `clap_event_header.time` block offset.
    pub sample_offset: u32,
    /// Zero-based MIDI channel for CLAP note events.
    pub channel: u8,
    /// CLAP-native note or raw MIDI payload.
    pub message: RetainedMidiMessage,
}

/// Allocation-free MIDI payload retained for one CLAP block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedMidiMessage {
    /// CLAP note-on payload.
    NoteOn {
        /// MIDI key number.
        key: u8,
        /// MIDI velocity.
        velocity: u8,
    },
    /// CLAP note-off payload.
    NoteOff {
        /// MIDI key number.
        key: u8,
    },
    /// Raw MIDI 1.0 payload used for CC, pitch bend, and channel pressure.
    Raw([u8; 3]),
}

fn clap_midi_event(event: RetainedMidiEvent) -> MidiEvent {
    let RetainedMidiMessage::Raw(data) = event.message else {
        unreachable!("raw CLAP MIDI conversion requires a raw payload");
    };
    MidiEvent::new(event.sample_offset, 0, data)
}

struct RetainedRuntime {
    started: Option<StartedPluginAudioProcessor<FloatHost>>,
    stopped: Option<StoppedPluginAudioProcessor<FloatHost>>,
    instance: PluginInstance<FloatHost>,
    _entry: PluginEntry,
    input_channels: [Vec<f32>; 2],
    output_channels: [Vec<f32>; 2],
    input_ports: AudioPorts,
    output_ports: AudioPorts,
    input_events: EventBuffer,
    output_events: EventBuffer,
    steady_time: u64,
}

impl Drop for RetainedRuntime {
    fn drop(&mut self) {
        if let Some(started) = self.started.take() {
            self.stopped = Some(started.stop_processing());
        }
        if let Some(stopped) = self.stopped.take() {
            self.instance.deactivate(stopped);
        }
    }
}

struct RetainedParameterAdmissionState {
    id: u32,
    min: f64,
    max: f64,
    // 0 settled; 1 lost input; 3 later same-ID accepted batch covers that loss.
    unresolved: AtomicU8,
}

/// Dynamically loaded CLAP processor retained for the lifetime of a compiled graph.
///
/// Construction, state I/O, parameter flush, activation, deactivation, and destruction
/// happen outside the audio callback. `process_stereo_in_place` is the only RT entry.
/// Its buffers and event storage are fixed at construction time.
pub struct RetainedClapProcessor {
    runtime: UnsafeCell<RetainedRuntime>,
    processing: AtomicBool,
    max_frames: usize,
    event_capacity: usize,
    latency_samples: u32,
    parameter_count: u32,
    parameter_admission: Vec<RetainedParameterAdmissionState>,
    unknown_parameter_loss: AtomicBool,
    #[cfg(feature = "test-lifecycle")]
    test_abi_trace: Vec<[AtomicU64; 10]>,
    #[cfg(feature = "test-lifecycle")]
    test_abi_count: AtomicUsize,
    #[cfg(feature = "test-lifecycle")]
    test_abi_truncated: AtomicBool,
    #[cfg(feature = "test-lifecycle")]
    test_native_calls: AtomicU64,
    #[cfg(feature = "test-lifecycle")]
    test_reject_after_prefix: AtomicUsize,
}

/// Service-side construction data for one processor in a retained chain.
#[derive(Clone, Debug, PartialEq)]
pub struct RetainedClapSpec {
    /// Descriptor identifier exported by the CLAP binary.
    pub plugin_id: String,
    /// Optional verified state loaded before activation.
    pub state: Option<Vec<u8>>,
    /// Initial parameters flushed before activation.
    pub initial_parameters: Vec<(u32, f64)>,
}

struct RetainedChainState {
    audio: Vec<f32>,
    dry: Vec<f32>,
    events: Vec<Vec<RetainedParameterEvent>>,
    midi_events: Vec<Vec<RetainedMidiEvent>>,
    frames: usize,
}

/// Fixed-size retained parameter admission classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedParameterAdmissionError {
    /// Exclusive chain state is currently owned; keep the caller's event.
    Busy,
    /// Parameter and MIDI records exhausted this member's fixed capacity.
    Full,
    /// This block's begin failed; its old frames/audio cannot be processed.
    BlockNotReady,
    /// No such retained member exists.
    InvalidMember,
    /// The point is not inside the admitted block (or at zero before a block).
    InvalidOffset,
    /// This member does not expose the requested CLAP ID.
    InvalidParameter,
    /// The native catalog rejects the nonfinite or out-of-range plain value.
    InvalidValue,
    /// The assembled parameter stream moved backwards inside this process interval.
    OutOfOrder,
}

/// Fixed-size cause returned by a retained chain without RT allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetainedChainFailureCause {
    /// Another caller owns chain state; no member was called.
    Busy,
    /// No valid nonzero process interval has begun; no member was called.
    BlockNotReady,
    /// A member rejected or failed its process call.
    ProcessorFailed,
}

/// Failure from this chain call, with a member only when one actually failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetainedChainFailure {
    /// Exact chain position, or `None` for chain admission failure.
    pub processor_index: Option<usize>,
    /// Fixed-size failure classification.
    pub cause: RetainedChainFailureCause,
}

/// Retained external CLAP instances plus preallocated block and event storage.
pub struct RetainedClapChain {
    processors: Vec<RetainedClapProcessor>,
    state: UnsafeCell<RetainedChainState>,
    access: AtomicBool,
    // 0: between blocks (control offset zero may queue); 1: admitted; 2: failed begin.
    block_admission: AtomicU8,
    pending_parameters: Vec<AtomicBool>,
    max_frames: usize,
    event_capacity: usize,
    latency_samples: u32,
}

// SAFETY: identical to `RetainedClapProcessor`; the compiled graph has one RT
// caller and control-side access ends before publication.
unsafe impl Send for RetainedClapChain {}
// SAFETY: mutable chain state is protected by the one-callback invariant and the
// non-reentrant `access` assertion.
unsafe impl Sync for RetainedClapChain {}

impl RetainedClapChain {
    /// Loads and starts every processor in chain order.
    pub fn load(
        path: impl AsRef<Path>,
        sample_rate: u32,
        max_frames: usize,
        event_capacity: usize,
        specs: &[RetainedClapSpec],
    ) -> Result<Self, ClapAdapterError> {
        if specs.is_empty() {
            return Err(ClapAdapterError::InvalidCapacity);
        }
        let path = path.as_ref();
        let mut processors = Vec::with_capacity(specs.len());
        let mut latency_samples = 0_u32;
        for spec in specs {
            let processor = RetainedClapProcessor::load(
                path,
                &spec.plugin_id,
                sample_rate,
                max_frames,
                event_capacity,
                spec.state.as_deref(),
                &spec.initial_parameters,
            )?;
            latency_samples = latency_samples.saturating_add(processor.latency_samples());
            processors.push(processor);
        }
        Ok(Self {
            state: UnsafeCell::new(RetainedChainState {
                audio: vec![0.0; max_frames.saturating_mul(2)],
                dry: vec![0.0; max_frames.saturating_mul(2)],
                events: (0..processors.len())
                    .map(|_| Vec::with_capacity(event_capacity))
                    .collect(),
                midi_events: (0..processors.len())
                    .map(|_| Vec::with_capacity(event_capacity))
                    .collect(),
                frames: 0,
            }),
            pending_parameters: (0..processors.len())
                .map(|_| AtomicBool::new(false))
                .collect(),
            processors,
            access: AtomicBool::new(false),
            block_admission: AtomicU8::new(0),
            max_frames,
            event_capacity,
            latency_samples,
        })
    }

    /// Returns the sum of live latency-extension values.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    /// Starts every retained processor on the processing thread.
    pub fn start_processing(&self) -> bool {
        for (started, processor) in self.processors.iter().enumerate() {
            if !processor.start_processing() {
                for processor in self.processors[..started].iter().rev() {
                    processor.stop_processing();
                }
                return false;
            }
        }
        true
    }

    /// Stops every retained processor on the processing thread.
    pub fn stop_processing(&self) {
        for processor in self.processors.iter().rev() {
            processor.stop_processing();
        }
    }

    /// Changes only one member's lifecycle for opt-in engine fault fixtures.
    ///
    /// Call only on the processing thread between blocks, with no concurrent
    /// chain/control access. This does not synthesize a process result or change
    /// checked-error selection. Other members keep their current lifecycle.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_set_member_started(&self, member: usize, started: bool) -> bool {
        let Some(processor) = self.processors.get(member) else {
            return false;
        };
        if started {
            processor.start_processing()
        } else {
            processor.stop_processing();
            !processor.is_started()
        }
    }

    /// Holds admission for opt-in, single-threaded lifecycle fixtures between blocks.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_set_chain_busy(&self, busy: bool) {
        self.access.store(busy, Ordering::Release);
    }

    /// Injects one host-side rejection after actual native processing of a prefix.
    ///
    /// This fixture is not a native plug-in returning CLAP_PROCESS_ERROR. The real
    /// plugin processes the selected parameter prefix, then the adapter reports
    /// failure so tests can inspect partial state mutation and retained ownership.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_reject_after_parameter_prefix(&self, member: usize, points: usize) -> bool {
        let Some(processor) = self.processors.get(member) else {
            return false;
        };
        processor
            .test_reject_after_prefix
            .store(points, Ordering::Release);
        true
    }

    /// Reads the real stopped vendor state without granting a capture receipt.
    ///
    /// Fixture-only observation after stopping this exact member, between calls.
    /// This never clears pending ownership or input-loss markers.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_stopped_vendor_state(&self, member: usize) -> Result<Vec<u8>, ClapAdapterError> {
        let processor = self
            .processors
            .get(member)
            .ok_or(ClapAdapterError::InvalidCapacity)?;
        if processor.is_started() {
            return Err(ClapAdapterError::ProcessingRejected);
        }
        processor.save_state_stopped()
    }

    /// Reads exact actual ABI record bytes observed immediately before native calls.
    ///
    /// Each tuple is (member-local native call number, original record bytes).
    /// Read only between callbacks on the owning fixture thread. Check completeness
    /// separately: storage is bounded and observation never allocates in process.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_abi_events(&self, member: usize) -> Vec<(u64, Vec<u8>)> {
        let Some(processor) = self.processors.get(member) else {
            return Vec::new();
        };
        processor
            .test_abi_trace
            .iter()
            .take(processor.test_abi_count.load(Ordering::Acquire))
            .map(|entry| {
                let mut bytes = Vec::with_capacity(64);
                for word in &entry[2..] {
                    bytes.extend_from_slice(&word.load(Ordering::Relaxed).to_le_bytes());
                }
                bytes.truncate(entry[1].load(Ordering::Relaxed) as usize);
                (entry[0].load(Ordering::Relaxed), bytes)
            })
            .collect()
    }

    /// Whether the bounded ABI observer retained every record of this member.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_abi_trace_complete(&self, member: usize) -> bool {
        self.processors
            .get(member)
            .is_some_and(|processor| !processor.test_abi_truncated.load(Ordering::Acquire))
    }

    /// Counts actual native process calls, excluding admission/zero/start failures.
    #[cfg(feature = "test-lifecycle")]
    pub fn test_native_process_calls(&self, member: usize) -> u64 {
        self.processors.get(member).map_or(0, |processor| {
            processor.test_native_calls.load(Ordering::Acquire)
        })
    }

    /// Whether this member can only recover by replacement from durable state.
    /// This read-only query refuses concurrent access, pending batches and known losses.
    pub fn can_reinstantiate_unknown_only(&self, member: usize) -> bool {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        let eligible = self.processors.get(member).is_some_and(|processor| {
            processor.unknown_parameter_loss.load(Ordering::Acquire)
                && !self.pending_parameters[member].load(Ordering::Acquire)
                && processor
                    .parameter_admission
                    .iter()
                    .all(|info| info.unresolved.load(Ordering::Acquire) == 0)
        });
        self.access.store(false, Ordering::Release);
        eligible
    }

    /// Saves one processor's opaque state while excluding the RT chain call.
    ///
    /// The caller must first stop transport and wait for the current callback to
    /// quiesce. The access flag is still required so a late callback cannot overlap
    /// the foreign main-thread state extension.
    pub fn save_state(&self, processor: usize) -> Result<Vec<u8>, ClapAdapterError> {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(ClapAdapterError::Host(
                "retained CLAP chain is still processing".to_owned(),
            ));
        }
        struct AccessGuard<'a>(&'a AtomicBool);
        impl Drop for AccessGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = AccessGuard(&self.access);
        let member = processor;
        let processor = self
            .processors
            .get(member)
            .ok_or(ClapAdapterError::InvalidCapacity)?;
        if self.pending_parameters[member].load(Ordering::Acquire) {
            return Err(ClapAdapterError::PendingParameterApplication);
        }
        if processor.has_unresolved_parameter_input() {
            return Err(ClapAdapterError::UnresolvedParameterInput);
        }
        let was_started = processor.is_started();
        if was_started {
            processor.stop_processing();
        }
        let state = processor.save_state_stopped();
        if was_started && !processor.start_processing() {
            return Err(ClapAdapterError::Host(
                "retained CLAP processor did not restart after state capture".to_owned(),
            ));
        }
        state
    }

    /// Starts a fresh audio interval, preserving unapplied parameter ownership.
    ///
    /// Only parameters survive. MIDI/note vectors retain their prior block-local
    /// semantics and are never replayed with a failed parameter batch.
    pub fn begin_block(&self, frames: usize) -> bool {
        self.block_admission.store(2, Ordering::Release);
        if frames > self.max_frames
            || self
                .access
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return false;
        }
        // SAFETY: `access` excludes reentry and graph publication excludes control access.
        let state = unsafe { &mut *self.state.get() };
        state.frames = frames;
        state.audio[..frames.saturating_mul(2)].fill(0.0);
        for events in &mut state.events {
            for event in events {
                event.sample_offset = 0;
            }
        }
        for events in &mut state.midi_events {
            events.clear();
        }
        self.block_admission
            .store(u8::from(frames != 0), Ordering::Release);
        self.access.store(false, Ordering::Release);
        true
    }

    /// Writes one input frame after `begin_block`.
    pub fn set_input_frame(&self, frame: usize, left: f32, right: f32) -> bool {
        if self.block_admission.load(Ordering::Acquire) != 1
            || self
                .access
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return false;
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let valid = frame < state.frames;
        if valid {
            state.audio[frame * 2] = left;
            state.audio[frame * 2 + 1] = right;
        }
        self.access.store(false, Ordering::Release);
        valid
    }

    /// Copies a complete prepared input block with one admission check.
    ///
    /// The iterator must cover exactly the interval admitted by `begin_block`.
    /// Samples remain private until `process_checked`; no sample arithmetic is
    /// performed. Like the scalar setter, this never waits for control access.
    pub fn set_input_block(&self, input: impl ExactSizeIterator<Item = (f32, f32)>) -> bool {
        if self.block_admission.load(Ordering::Acquire) != 1
            || self
                .access
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return false;
        }
        // SAFETY: the same existing UnsafeCell access boundary as set_input_frame;
        // `access` excludes reentry and graph publication excludes control access.
        let state = unsafe { &mut *self.state.get() };
        let valid = input.len() == state.frames;
        if valid {
            for (destination, (left, right)) in state.audio[..state.frames * 2]
                .chunks_exact_mut(2)
                .zip(input)
            {
                destination[0] = left;
                destination[1] = right;
            }
        }
        self.access.store(false, Ordering::Release);
        valid
    }

    /// Appends a generated/direct point, recording target-local loss on refusal.
    ///
    /// FIFO owners must instead use `try_push_parameter_event` and retain their
    /// event for retry. Legacy generated/control callers cannot retain a refused
    /// point, so even callers that ignore this bool cannot make stale state authoritative.
    pub fn push_parameter_event(&self, processor: usize, event: RetainedParameterEvent) -> bool {
        match self.try_push_parameter_event(processor, event) {
            Ok(()) => true,
            Err(_) => {
                self.record_parameter_input_loss(processor, Some(event.parameter_id));
                false
            }
        }
    }

    /// Marks a lost direct/generated input for this exact member and parameter.
    ///
    /// A known ID resolves only after a later accepted point for that same ID is
    /// successfully processed. Unknown IDs require correct member regeneration;
    /// unrelated parameters, members and callback boundaries cannot erase them.
    pub fn record_parameter_input_loss(&self, processor: usize, parameter_id: Option<u32>) {
        if let Some(processor) = self.processors.get(processor) {
            processor.record_parameter_input_loss(parameter_id);
        }
    }

    /// Tries one ordered point without transferring ownership on refusal.
    pub fn try_push_parameter_event(
        &self,
        processor: usize,
        event: RetainedParameterEvent,
    ) -> Result<(), RetainedParameterAdmissionError> {
        use RetainedParameterAdmissionError as E;
        let Some(member) = self.processors.get(processor) else {
            return Err(E::InvalidMember);
        };
        member.validate_parameter(event.parameter_id, event.value)?;
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(E::Busy);
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let admission = self.block_admission.load(Ordering::Acquire);
        let result = if admission == 2 {
            Err(E::BlockNotReady)
        } else if (admission == 1 && event.sample_offset as usize >= state.frames)
            || (admission == 0 && event.sample_offset != 0)
        {
            Err(E::InvalidOffset)
        } else {
            let events = &mut state.events[processor];
            if events.len() + state.midi_events[processor].len() >= self.event_capacity {
                Err(E::Full)
            } else if events
                .last()
                .is_some_and(|previous| previous.sample_offset > event.sample_offset)
            {
                Err(E::OutOfOrder)
            } else {
                events.push(event);
                member.parameter_accepted(event.parameter_id);
                self.pending_parameters[processor].store(true, Ordering::Release);
                Ok(())
            }
        };
        self.access.store(false, Ordering::Release);
        result
    }

    /// Appends one ordered MIDI note event for one retained instance.
    pub fn push_note_event(&self, processor: usize, event: RetainedNoteEvent) -> bool {
        self.push_midi_event(
            processor,
            RetainedMidiEvent {
                sample_offset: event.sample_offset,
                channel: event.channel.min(15),
                message: if event.note_on {
                    RetainedMidiMessage::NoteOn {
                        key: event.key.min(127),
                        velocity: event.velocity.min(127),
                    }
                } else {
                    RetainedMidiMessage::NoteOff {
                        key: event.key.min(127),
                    }
                },
            },
        )
    }

    /// Appends one ordered raw MIDI event for one retained instance.
    pub fn push_midi_event(&self, processor: usize, event: RetainedMidiEvent) -> bool {
        if self.block_admission.load(Ordering::Acquire) != 1
            || self
                .access
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return false;
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let valid =
            processor < state.midi_events.len() && (event.sample_offset as usize) < state.frames;
        let pushed = if valid {
            let events = &mut state.midi_events[processor];
            if events.len() + state.events[processor].len() < self.event_capacity
                && events
                    .last()
                    .is_none_or(|previous| previous.sample_offset <= event.sample_offset)
            {
                events.push(event);
                true
            } else {
                false
            }
        } else {
            false
        };
        self.access.store(false, Ordering::Release);
        pushed
    }

    /// Compatibility wrapper for callers that only need success or failure.
    pub fn process(&self) -> bool {
        self.process_checked().is_ok()
    }

    /// Runs the complete chain in order. A failed foreign process leaves the block dry.
    pub fn process_checked(&self) -> Result<(), RetainedChainFailure> {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(RetainedChainFailure {
                processor_index: None,
                cause: RetainedChainFailureCause::Busy,
            });
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let frames = state.frames;
        if self.block_admission.load(Ordering::Acquire) != 1 || frames == 0 {
            self.access.store(false, Ordering::Release);
            return Err(RetainedChainFailure {
                processor_index: None,
                cause: RetainedChainFailureCause::BlockNotReady,
            });
        }
        let samples = frames.saturating_mul(2);
        state.dry[..samples].copy_from_slice(&state.audio[..samples]);
        let mut result = Ok(());
        for (index, processor) in self.processors.iter().enumerate() {
            if !processor.process_stereo_in_place(
                &mut state.audio[..samples],
                &state.events[index],
                &state.midi_events[index],
            ) {
                result = Err(RetainedChainFailure {
                    processor_index: Some(index),
                    cause: RetainedChainFailureCause::ProcessorFailed,
                });
                break;
            }
            // This exact member, not the whole chain or enqueue bool, supplied
            // the application receipt. Failed/uncalled later members keep theirs.
            for event in &state.events[index] {
                processor.parameter_applied(event.parameter_id);
            }
            state.events[index].clear();
            self.pending_parameters[index].store(false, Ordering::Release);
        }
        self.block_admission.store(0, Ordering::Release);
        if result.is_err() {
            state.audio[..samples].copy_from_slice(&state.dry[..samples]);
        }
        self.access.store(false, Ordering::Release);
        result
    }

    /// Reads one processed output frame.
    pub fn output_frame(&self, frame: usize) -> Option<(f32, f32)> {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &*self.state.get() };
        let result =
            (frame < state.frames).then(|| (state.audio[frame * 2], state.audio[frame * 2 + 1]));
        self.access.store(false, Ordering::Release);
        result
    }
}

// SAFETY: Float publishes one graph to exactly one audio callback at a time. The
// callback is the only caller of `process_stereo_in_place`; control-side lifecycle
// access ends before publication and resumes only after basedrop retirement.
unsafe impl Send for RetainedClapProcessor {}
// SAFETY: the same single-callback invariant is asserted by `processing`. Shared
// references exist for graph ownership only, not concurrent processing.
unsafe impl Sync for RetainedClapProcessor {}

impl RetainedClapProcessor {
    /// Expands validated parameter segments into exact integer-sample CLAP points.
    ///
    /// Capacity is checked after curve expansion and before allocating the event vector.
    pub fn prepare_parameter_events(
        &self,
        frames: usize,
        segments: &[ParameterSegment],
        subspans: &[PreparedSubspan],
        midi_events: &[RetainedMidiEvent],
        budget: EventPlanBudget,
    ) -> Result<PreparedParameterEvents, ClapAdapterError> {
        if frames > self.max_frames {
            return Err(ClapAdapterError::InvalidPreparedPlan);
        }
        prepare_parameter_events(
            frames,
            segments,
            subspans,
            midi_events,
            budget,
            self.event_capacity,
        )
    }

    /// Sends a prepared immutable plan through the checked processor path without allocation.
    pub fn process_prepared(
        &self,
        audio: &mut [f32],
        plan: &PreparedParameterEvents,
        midi_events: &[RetainedMidiEvent],
    ) -> Result<bool, ClapAdapterError> {
        if !audio.len().is_multiple_of(2) {
            return Err(ClapAdapterError::InvalidAudio);
        }
        let frames = audio.len() / 2;
        if frames != plan.frames || frames > self.max_frames || midi_events.len() != plan.midi_count
        {
            return Err(ClapAdapterError::InvalidPreparedPlan);
        }
        let midi_bytes = midi_events
            .iter()
            .try_fold(0_usize, |sum, event| {
                sum.checked_add(midi_abi_bytes(*event))
            })
            .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
        let expected_bytes = plan
            .events
            .len()
            .checked_mul(std::mem::size_of::<clap_event_param_value>())
            .and_then(|bytes| bytes.checked_add(midi_bytes))
            .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
        if expected_bytes != plan.event_bytes || plan.extra_bytes != 0 {
            return Err(ClapAdapterError::InvalidPreparedPlan);
        }
        self.process_stereo_in_place_checked(audio, &plan.events, midi_events)
    }

    /// Loads, configures, activates, and starts one retained stereo processor.
    pub fn load(
        path: impl AsRef<Path>,
        plugin_id: &str,
        sample_rate: u32,
        max_frames: usize,
        event_capacity: usize,
        state_bytes: Option<&[u8]>,
        initial_parameters: &[(u32, f64)],
    ) -> Result<Self, ClapAdapterError> {
        if max_frames == 0 || event_capacity == 0 {
            return Err(ClapAdapterError::InvalidCapacity);
        }
        // SAFETY: this adapter is the sole audited foreign-code boundary. The entry
        // remains retained until every processor and instance has been destroyed.
        let entry = unsafe { PluginEntry::load(path.as_ref()) }
            .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        let descriptor = entry
            .get_plugin_factory()
            .ok_or_else(|| ClapAdapterError::Host("missing plug-in factory".to_owned()))?
            .plugin_descriptors()
            .find(|descriptor| {
                descriptor
                    .id()
                    .is_some_and(|id| id.to_bytes() == plugin_id.as_bytes())
            })
            .ok_or_else(|| ClapAdapterError::NotFound(plugin_id.to_owned()))?;
        let host_info = HostInfo::new(
            "Float DAW",
            "Float DAW",
            "https://example.invalid/float-daw",
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        let mut instance = PluginInstance::<FloatHost>::new(
            |_| FloatHostShared,
            |_| (),
            &entry,
            descriptor
                .id()
                .ok_or_else(|| ClapAdapterError::Host("descriptor has no ID".to_owned()))?,
            &host_info,
        )
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        let params = instance
            .plugin_handle()
            .get_extension::<PluginParams>()
            .ok_or_else(|| ClapAdapterError::Host("missing CLAP params extension".to_owned()))?;
        let state = instance
            .plugin_handle()
            .get_extension::<PluginState>()
            .ok_or_else(|| ClapAdapterError::Host("missing CLAP state extension".to_owned()))?;
        let latency = instance
            .plugin_handle()
            .get_extension::<PluginLatency>()
            .ok_or_else(|| ClapAdapterError::Host("missing CLAP latency extension".to_owned()))?;
        let parameter_count = params.count(&mut instance.plugin_handle());
        let mut parameter_admission = Vec::with_capacity(parameter_count as usize);
        let mut info_buffer = ParamInfoBuffer::new();
        for index in 0..parameter_count {
            let info = params
                .get_info(&mut instance.plugin_handle(), index, &mut info_buffer)
                .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
            parameter_admission.push(RetainedParameterAdmissionState {
                id: info.id.get(),
                min: info.min_value,
                max: info.max_value,
                unresolved: AtomicU8::new(0),
            });
        }
        if let Some(bytes) = state_bytes {
            let mut input = bytes;
            state
                .load(&mut instance.plugin_handle(), &mut input)
                .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        }
        if !initial_parameters.is_empty() {
            let mut input = EventBuffer::with_capacity(initial_parameters.len());
            for (parameter_id, value) in initial_parameters {
                input.push(&ParamValueEvent::new(
                    0,
                    ClapId::new(*parameter_id),
                    Pckn::match_all(),
                    *value,
                    Cookie::empty(),
                ));
            }
            let input = InputEvents::from_buffer(&input);
            let mut output = EventBuffer::new();
            let mut output = OutputEvents::from_buffer(&mut output);
            let mut inactive = instance
                .inactive_plugin_handle()
                .ok_or_else(|| ClapAdapterError::Host("plugin unexpectedly active".to_owned()))?;
            params.flush(&mut inactive, &input, &mut output);
        }
        let latency_samples = latency.get(&mut instance.plugin_handle());
        let frame_count =
            u32::try_from(max_frames).map_err(|_| ClapAdapterError::InvalidCapacity)?;
        let stopped = instance
            .activate(
                |_, _| (),
                PluginAudioConfiguration {
                    sample_rate: f64::from(sample_rate),
                    min_frames_count: 1,
                    max_frames_count: frame_count,
                },
            )
            .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        Ok(Self {
            runtime: UnsafeCell::new(RetainedRuntime {
                started: None,
                stopped: Some(stopped),
                instance,
                _entry: entry,
                input_channels: [vec![0.0; max_frames], vec![0.0; max_frames]],
                output_channels: [vec![0.0; max_frames], vec![0.0; max_frames]],
                input_ports: AudioPorts::with_capacity(2, 1),
                output_ports: AudioPorts::with_capacity(2, 1),
                input_events: EventBuffer::with_capacity(event_capacity),
                output_events: EventBuffer::with_capacity(event_capacity),
                steady_time: 0,
            }),
            processing: AtomicBool::new(false),
            max_frames,
            event_capacity,
            latency_samples,
            parameter_count,
            parameter_admission,
            unknown_parameter_loss: AtomicBool::new(false),
            #[cfg(feature = "test-lifecycle")]
            test_abi_trace: (0..event_capacity.saturating_mul(2))
                .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
                .collect(),
            #[cfg(feature = "test-lifecycle")]
            test_abi_count: AtomicUsize::new(0),
            #[cfg(feature = "test-lifecycle")]
            test_abi_truncated: AtomicBool::new(false),
            #[cfg(feature = "test-lifecycle")]
            test_native_calls: AtomicU64::new(0),
            #[cfg(feature = "test-lifecycle")]
            test_reject_after_prefix: AtomicUsize::new(usize::MAX),
        })
    }

    /// Returns latency queried through the live CLAP host extension.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    fn validate_parameter(
        &self,
        id: u32,
        value: f64,
    ) -> Result<(), RetainedParameterAdmissionError> {
        let info = self
            .parameter_admission
            .iter()
            .find(|info| info.id == id)
            .ok_or(RetainedParameterAdmissionError::InvalidParameter)?;
        if !value.is_finite() || value < info.min || value > info.max {
            Err(RetainedParameterAdmissionError::InvalidValue)
        } else {
            Ok(())
        }
    }

    fn record_parameter_input_loss(&self, id: Option<u32>) {
        if let Some(info) = self
            .parameter_admission
            .iter()
            .find(|info| Some(info.id) == id)
        {
            info.unresolved.store(1, Ordering::Release);
        } else {
            self.unknown_parameter_loss.store(true, Ordering::Release);
        }
    }

    fn parameter_accepted(&self, id: u32) {
        if let Some(info) = self.parameter_admission.iter().find(|info| info.id == id) {
            let _ = info
                .unresolved
                .compare_exchange(1, 3, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    fn parameter_applied(&self, id: u32) {
        if let Some(info) = self.parameter_admission.iter().find(|info| info.id == id) {
            let _ = info
                .unresolved
                .compare_exchange(3, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    fn has_unresolved_parameter_input(&self) -> bool {
        self.unknown_parameter_loss.load(Ordering::Acquire)
            || self
                .parameter_admission
                .iter()
                .any(|info| info.unresolved.load(Ordering::Acquire) != 0)
    }

    /// Returns the live CLAP parameter count.
    pub const fn parameter_count(&self) -> u32 {
        self.parameter_count
    }

    /// Starts the CLAP process state on the thread that will process audio.
    pub fn start_processing(&self) -> bool {
        if self
            .processing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        // SAFETY: graph publication gives one processing thread exclusive lifecycle access.
        let runtime = unsafe { &mut *self.runtime.get() };
        let result = if runtime.started.is_some() {
            true
        } else if let Some(stopped) = runtime.stopped.take() {
            match stopped.start_processing() {
                Ok(started) => {
                    runtime.started = Some(started);
                    true
                }
                Err(error) => {
                    runtime.stopped = Some(error.into_stopped_processor());
                    false
                }
            }
        } else {
            false
        };
        self.processing.store(false, Ordering::Release);
        result
    }

    /// Stops the CLAP process state on the processing thread before retirement.
    pub fn stop_processing(&self) {
        if self
            .processing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        // SAFETY: graph publication gives one processing thread exclusive lifecycle access.
        let runtime = unsafe { &mut *self.runtime.get() };
        if let Some(started) = runtime.started.take() {
            runtime.stopped = Some(started.stop_processing());
        }
        self.processing.store(false, Ordering::Release);
    }

    fn is_started(&self) -> bool {
        // SAFETY: callers hold the parent chain access flag, which excludes the
        // only processing caller and every lifecycle transition.
        unsafe { (&*self.runtime.get()).started.is_some() }
    }

    fn save_state_stopped(&self) -> Result<Vec<u8>, ClapAdapterError> {
        if self
            .processing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(ClapAdapterError::Host(
                "retained CLAP processor is still processing".to_owned(),
            ));
        }
        struct ProcessingGuard<'a>(&'a AtomicBool);
        impl Drop for ProcessingGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = ProcessingGuard(&self.processing);
        // SAFETY: the processing flag excludes audio/lifecycle access and the
        // parent chain access flag excludes its outer block state.
        let runtime = unsafe { &mut *self.runtime.get() };
        if runtime.started.is_some() {
            return Err(ClapAdapterError::Host(
                "CLAP state capture requires stopped processing".to_owned(),
            ));
        }
        let state = runtime
            .instance
            .plugin_handle()
            .get_extension::<PluginState>()
            .ok_or_else(|| ClapAdapterError::Host("missing CLAP state extension".to_owned()))?;
        let mut bytes = Vec::new();
        state
            .save(&mut runtime.instance.plugin_handle(), &mut bytes)
            .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
        Ok(bytes)
    }

    /// Processes one interleaved stereo block with prevalidated CLAP parameter events.
    ///
    /// Returns `false` and leaves the input dry if capacity, ordering, reentrancy, or
    /// the foreign processor fails. Float's glue performs no allocation, locking, I/O,
    /// or explicit syscall in this method.
    pub fn process_stereo_in_place(
        &self,
        audio: &mut [f32],
        events: &[RetainedParameterEvent],
        midi_events: &[RetainedMidiEvent],
    ) -> bool {
        self.process_stereo_in_place_checked(audio, events, midi_events)
            .unwrap_or(false)
    }

    /// Processes a block and returns a typed error when converted records exceed capacity.
    /// Input MIDI is supported; generated CLAP output events and MIDI remain unsupported.
    pub fn process_stereo_in_place_checked(
        &self,
        audio: &mut [f32],
        events: &[RetainedParameterEvent],
        midi_events: &[RetainedMidiEvent],
    ) -> Result<bool, ClapAdapterError> {
        let required = events
            .len()
            .checked_add(midi_events.len())
            .ok_or(ClapAdapterError::InvalidPreparedPlan)?;
        if required > self.event_capacity {
            return Err(ClapAdapterError::ExpandedEventCapacity {
                required,
                capacity: self.event_capacity,
            });
        }
        Ok(self.process_stereo_in_place_impl(audio, events, midi_events))
    }

    #[cfg(feature = "test-lifecycle")]
    fn test_record_native_abi(&self, events: &EventBuffer) {
        let call = self.test_native_calls.fetch_add(1, Ordering::AcqRel);
        for event in events.iter() {
            let bytes = event.as_bytes();
            let index = self.test_abi_count.load(Ordering::Relaxed);
            let Some(entry) = self.test_abi_trace.get(index).filter(|_| bytes.len() <= 64) else {
                self.test_abi_truncated.store(true, Ordering::Release);
                continue;
            };
            entry[0].store(call, Ordering::Relaxed);
            entry[1].store(bytes.len() as u64, Ordering::Relaxed);
            for (slot, chunk) in entry[2..].iter().zip(bytes.chunks(8)) {
                let mut packed = [0_u8; 8];
                packed[..chunk.len()].copy_from_slice(chunk);
                slot.store(u64::from_le_bytes(packed), Ordering::Relaxed);
            }
            self.test_abi_count.store(index + 1, Ordering::Release);
        }
    }

    fn process_stereo_in_place_impl(
        &self,
        audio: &mut [f32],
        events: &[RetainedParameterEvent],
        midi_events: &[RetainedMidiEvent],
    ) -> bool {
        if !audio.len().is_multiple_of(2) {
            return false;
        }
        let frames = audio.len() / 2;
        if frames > self.max_frames
            || events.len() > self.event_capacity
            || events.len().saturating_add(midi_events.len()) > self.event_capacity
        {
            return false;
        }
        if events
            .iter()
            .any(|event| event.sample_offset as usize >= frames || !event.value.is_finite())
            || events
                .windows(2)
                .any(|pair| pair[0].sample_offset > pair[1].sample_offset)
            || midi_events
                .iter()
                .any(|event| event.sample_offset as usize >= frames)
            || midi_events
                .windows(2)
                .any(|pair| pair[0].sample_offset > pair[1].sample_offset)
        {
            return false;
        }
        if self
            .processing
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        struct ProcessingGuard<'a>(&'a AtomicBool);
        impl Drop for ProcessingGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = ProcessingGuard(&self.processing);

        // SAFETY: the single-callback invariant is checked above. No control-side
        // method can access the runtime after this processor is published.
        let runtime = unsafe { &mut *self.runtime.get() };
        for (frame, samples) in audio.as_chunks::<2>().0.iter().enumerate() {
            runtime.input_channels[0][frame] = samples[0];
            runtime.input_channels[1][frame] = samples[1];
        }
        #[cfg(feature = "test-lifecycle")]
        let forced_prefix = self
            .test_reject_after_prefix
            .swap(usize::MAX, Ordering::AcqRel);
        #[cfg(feature = "test-lifecycle")]
        let events = &events[..events.len().min(forced_prefix)];
        runtime.input_events.clear();
        let mut parameter_index = 0;
        let mut note_index = 0;
        while parameter_index < events.len() || note_index < midi_events.len() {
            let take_parameter = note_index == midi_events.len()
                || (parameter_index < events.len()
                    && events[parameter_index].sample_offset
                        <= midi_events[note_index].sample_offset);
            if take_parameter {
                let event = events[parameter_index];
                runtime.input_events.push(&ParamValueEvent::new(
                    event.sample_offset,
                    ClapId::new(event.parameter_id),
                    Pckn::match_all(),
                    event.value,
                    Cookie::empty(),
                ));
                parameter_index += 1;
            } else {
                let event = midi_events[note_index];
                match event.message {
                    RetainedMidiMessage::NoteOn { key, velocity } => {
                        let target = Pckn::new(
                            0_u16,
                            u16::from(event.channel.min(15)),
                            u16::from(key),
                            u32::from(key),
                        );
                        runtime.input_events.push(&NoteOnEvent::new(
                            event.sample_offset,
                            target,
                            f64::from(velocity) / 127.0,
                        ));
                    }
                    RetainedMidiMessage::NoteOff { key } => {
                        let target = Pckn::new(
                            0_u16,
                            u16::from(event.channel.min(15)),
                            u16::from(key),
                            u32::from(key),
                        );
                        runtime.input_events.push(&NoteOffEvent::new(
                            event.sample_offset,
                            target,
                            0.0,
                        ));
                    }
                    RetainedMidiMessage::Raw(_) => {
                        runtime.input_events.push(&clap_midi_event(event));
                    }
                }
                note_index += 1;
            }
        }
        runtime.output_events.clear();
        let input_events = InputEvents::from_buffer(&runtime.input_events);
        let mut output_events = OutputEvents::from_buffer(&mut runtime.output_events);
        let input_audio = runtime.input_ports.with_input_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_input_only(
                runtime
                    .input_channels
                    .iter_mut()
                    .map(|channel| InputChannel::variable(&mut channel[..frames])),
            ),
        }]);
        let mut output_audio = runtime.output_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(
                runtime
                    .output_channels
                    .iter_mut()
                    .map(|channel| &mut channel[..frames]),
            ),
        }]);
        let Some(started) = runtime.started.as_mut() else {
            return false;
        };
        #[cfg(feature = "test-lifecycle")]
        self.test_record_native_abi(&runtime.input_events);
        if started
            .process(
                &input_audio,
                &mut output_audio,
                &input_events,
                &mut output_events,
                Some(runtime.steady_time),
                None,
            )
            .is_err()
        {
            return false;
        }
        runtime.steady_time = runtime.steady_time.wrapping_add(frames as u64);
        #[cfg(feature = "test-lifecycle")]
        if forced_prefix != usize::MAX {
            return false;
        }
        for frame in 0..frames {
            audio[frame * 2] = runtime.output_channels[0][frame];
            audio[frame * 2 + 1] = runtime.output_channels[1][frame];
        }
        true
    }
}

/// Loads a CLAP binary, runs its full lifecycle, and returns one processed stereo block.
///
/// Dynamic loading is isolated here because `clack-host` correctly marks trusting a
/// foreign binary's CLAP entry point as unsafe.
pub fn process_stereo_binary(
    path: impl AsRef<Path>,
    plugin_id: &str,
    sample_rate: u32,
    input: &[f32],
) -> Result<Vec<f32>, ClapAdapterError> {
    Ok(process_stereo_binary_configured(
        path,
        plugin_id,
        sample_rate,
        input,
        &ProcessConfig::default(),
    )?
    .audio)
}

/// Loads a CLAP binary and exercises params/flush, state, latency, events, and audio.
pub fn process_stereo_binary_configured(
    path: impl AsRef<Path>,
    plugin_id: &str,
    sample_rate: u32,
    input: &[f32],
    config: &ProcessConfig,
) -> Result<ProcessResult, ClapAdapterError> {
    if !input.len().is_multiple_of(2) {
        return Err(ClapAdapterError::InvalidAudio);
    }
    let frames = input.len() / 2;
    let frame_count =
        u32::try_from(frames).map_err(|error| ClapAdapterError::Host(error.to_string()))?;

    // SAFETY: this adapter is the sole audited foreign-code boundary. The loaded
    // entry remains owned for the complete instance and processor lifecycle.
    let entry = unsafe { PluginEntry::load(path.as_ref()) }
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
    let descriptor = entry
        .get_plugin_factory()
        .ok_or_else(|| ClapAdapterError::Host("missing plug-in factory".to_owned()))?
        .plugin_descriptors()
        .find(|descriptor| {
            descriptor
                .id()
                .is_some_and(|id| id.to_bytes() == plugin_id.as_bytes())
        })
        .ok_or_else(|| ClapAdapterError::NotFound(plugin_id.to_owned()))?;
    let host_info = HostInfo::new(
        "Float DAW",
        "Float DAW",
        "https://example.invalid/float-daw",
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
    let mut instance = PluginInstance::<FloatHost>::new(
        |_| FloatHostShared,
        |_| (),
        &entry,
        descriptor
            .id()
            .ok_or_else(|| ClapAdapterError::Host("descriptor has no ID".to_owned()))?,
        &host_info,
    )
    .map_err(|error| ClapAdapterError::Host(error.to_string()))?;

    let params = instance
        .plugin_handle()
        .get_extension::<PluginParams>()
        .ok_or_else(|| ClapAdapterError::Host("missing CLAP params extension".to_owned()))?;
    let state = instance
        .plugin_handle()
        .get_extension::<PluginState>()
        .ok_or_else(|| ClapAdapterError::Host("missing CLAP state extension".to_owned()))?;
    let latency = instance
        .plugin_handle()
        .get_extension::<PluginLatency>()
        .ok_or_else(|| ClapAdapterError::Host("missing CLAP latency extension".to_owned()))?;
    let parameter_count = params.count(&mut instance.plugin_handle());
    if let Some(bytes) = &config.state {
        state
            .load(&mut instance.plugin_handle(), &mut bytes.as_slice())
            .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
    }
    if !config.flushed_parameters.is_empty() {
        let mut input_events_buffer = EventBuffer::with_capacity(config.flushed_parameters.len());
        for (parameter_id, value) in &config.flushed_parameters {
            input_events_buffer.push(&ParamValueEvent::new(
                0,
                ClapId::new(*parameter_id),
                Pckn::match_all(),
                *value,
                Cookie::empty(),
            ));
        }
        let input_events = InputEvents::from_buffer(&input_events_buffer);
        let mut output_events_buffer = EventBuffer::new();
        let mut output_events = OutputEvents::from_buffer(&mut output_events_buffer);
        let mut inactive = instance
            .inactive_plugin_handle()
            .ok_or_else(|| ClapAdapterError::Host("plugin unexpectedly active".to_owned()))?;
        params.flush(&mut inactive, &input_events, &mut output_events);
    }
    let latency_samples = latency.get(&mut instance.plugin_handle());
    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: f64::from(sample_rate),
                min_frames_count: frame_count,
                max_frames_count: frame_count,
            },
        )
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
    let mut started = stopped
        .start_processing()
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;

    let mut input_channels = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
    for (frame, samples) in input.as_chunks::<2>().0.iter().enumerate() {
        input_channels[0][frame] = samples[0];
        input_channels[1][frame] = samples[1];
    }
    let mut output_channels = [vec![0.0_f32; frames], vec![0.0_f32; frames]];
    let mut input_ports = AudioPorts::with_capacity(2, 1);
    let mut output_ports = AudioPorts::with_capacity(2, 1);
    let mut input_events_buffer = EventBuffer::with_capacity(config.events.len());
    for event in &config.events {
        input_events_buffer.push(&ParamValueEvent::new(
            event.sample_offset,
            ClapId::new(event.parameter_id),
            Pckn::match_all(),
            event.value,
            Cookie::empty(),
        ));
    }
    let mut output_events_buffer = EventBuffer::new();
    let input_events = InputEvents::from_buffer(&input_events_buffer);
    let mut output_events = OutputEvents::from_buffer(&mut output_events_buffer);
    let input_audio = input_ports.with_input_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_input_only(
            input_channels
                .iter_mut()
                .map(|channel| InputChannel::variable(channel.as_mut_slice())),
        ),
    }]);
    let mut output_audio = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(
            output_channels
                .iter_mut()
                .map(|channel| channel.as_mut_slice()),
        ),
    }]);
    started
        .process(
            &input_audio,
            &mut output_audio,
            &input_events,
            &mut output_events,
            None,
            None,
        )
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;

    let stopped = started.stop_processing();
    let mut saved_state = Vec::new();
    state
        .save(&mut instance.plugin_handle(), &mut saved_state)
        .map_err(|error| ClapAdapterError::Host(error.to_string()))?;
    instance.deactivate(stopped);
    let mut output = Vec::with_capacity(input.len());
    for (left, right) in output_channels[0]
        .iter()
        .zip(output_channels[1].iter())
        .take(frames)
    {
        output.push(*left);
        output.push(*right);
    }
    Ok(ProcessResult {
        audio: output,
        state: saved_state,
        latency_samples,
        parameter_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(
        records: usize,
        event_bytes: usize,
        subspans: usize,
        subspan_bytes: usize,
        extra: usize,
    ) -> EventPlanBudget {
        EventPlanBudget {
            max_records: records,
            max_event_bytes: event_bytes,
            max_subspans: subspans,
            max_subspan_bytes: subspan_bytes,
            max_extra_bytes: extra,
            max_total_bytes: usize::MAX,
            alignment: 64,
        }
    }

    fn segment(
        id: u32,
        start: u32,
        end: u32,
        a: f64,
        b: f64,
        curve: ParameterSegmentCurve,
    ) -> ParameterSegment {
        ParameterSegment {
            parameter_id: id,
            start_sample: start,
            end_sample: end,
            start_value: a,
            end_value: b,
            curve,
        }
    }

    #[test]
    fn expansion_capacity_counts_points_after_lane_format_expansion() {
        let segments = [
            segment(
                1,
                0,
                4,
                0.0,
                1.0,
                ParameterSegmentCurve::Power { exponent: 2.0 },
            ),
            segment(
                2,
                2,
                6,
                1.0,
                0.0,
                ParameterSegmentCurve::Power { exponent: 0.5 },
            ),
            segment(3, 3, 6, 0.25, 0.75, ParameterSegmentCurve::Step),
        ];
        let spans = [
            PreparedSubspan {
                start_sample: 0,
                end_sample: 3,
            },
            PreparedSubspan {
                start_sample: 3,
                end_sample: 6,
            },
        ];
        let abi_bytes = 10 * std::mem::size_of::<clap_event_param_value>();
        let plan = prepare_parameter_events(
            6,
            &segments,
            &spans,
            &[],
            budget(10, abi_bytes, 2, 128, 0),
            10,
        )
        .unwrap();
        assert_eq!(plan.events.len(), 10);
        assert_eq!(plan.subspan_count(), 2);
        assert_eq!(plan.subspan_bytes(), 128);
        assert_eq!(plan.event_bytes(), abi_bytes);
        assert_eq!(
            plan.events
                .iter()
                .filter(|e| e.sample_offset == 3)
                .map(|e| e.parameter_id)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(plan.events.iter().any(|event| {
            event.parameter_id == 3 && event.sample_offset == 2 && event.value == 0.25
        }));
        assert!(plan.events.iter().any(|event| {
            event.parameter_id == 3 && event.sample_offset == 3 && event.value == 0.75
        }));
        assert_eq!(
            plan.events
                .iter()
                .find(|e| e.parameter_id == 1 && e.sample_offset == 3)
                .unwrap()
                .value,
            1.0
        );
    }

    #[test]
    fn expanded_capacity_rejects_exactly_one_over_without_truncating() {
        let segments = [
            segment(
                1,
                0,
                4,
                0.0,
                1.0,
                ParameterSegmentCurve::Power { exponent: 2.0 },
            ),
            segment(
                2,
                2,
                6,
                1.0,
                0.0,
                ParameterSegmentCurve::Power { exponent: 0.5 },
            ),
            segment(3, 3, 6, 0.25, 0.75, ParameterSegmentCurve::Step),
        ];
        let spans = [
            PreparedSubspan {
                start_sample: 0,
                end_sample: 3,
            },
            PreparedSubspan {
                start_sample: 3,
                end_sample: 6,
            },
        ];
        assert_eq!(
            prepare_parameter_events(
                6,
                &segments,
                &spans,
                &[],
                budget(8, usize::MAX, 2, 128, usize::MAX),
                usize::MAX
            )
            .unwrap_err(),
            ClapAdapterError::EventPlanBudgetExceeded {
                resource: "records",
                required: 10,
                capacity: 8
            }
        );
    }

    #[test]
    fn malformed_curve_or_loop_span_is_rejected() {
        let bad_curve = [segment(
            1,
            0,
            2,
            0.0,
            1.0,
            ParameterSegmentCurve::Power {
                exponent: f64::INFINITY,
            },
        )];
        let good_span = [PreparedSubspan {
            start_sample: 0,
            end_sample: 2,
        }];
        assert_eq!(
            prepare_parameter_events(2, &bad_curve, &good_span, &[], budget(4, 9999, 1, 64, 0), 4),
            Err(ClapAdapterError::InvalidPreparedPlan)
        );
        let bad_loop = [
            PreparedSubspan {
                start_sample: 0,
                end_sample: 1,
            },
            PreparedSubspan {
                start_sample: 2,
                end_sample: 4,
            },
        ];
        assert_eq!(
            prepare_parameter_events(4, &[], &bad_loop, &[], budget(4, 9999, 2, 128, 0), 4),
            Err(ClapAdapterError::InvalidPreparedPlan)
        );
    }

    #[test]
    fn subspan_wire_size_overflow_is_rejected() {
        assert_eq!(checked_subspan_wire_bytes(usize::MAX), None);
    }

    #[test]
    fn all_plan_resource_budgets_accept_exact_and_reject_one_over() {
        let segments = [
            segment(
                1,
                0,
                4,
                0.0,
                1.0,
                ParameterSegmentCurve::Power { exponent: 2.0 },
            ),
            segment(
                2,
                2,
                6,
                1.0,
                0.0,
                ParameterSegmentCurve::Power { exponent: 0.5 },
            ),
            segment(3, 3, 6, 0.25, 0.75, ParameterSegmentCurve::Step),
        ];
        let spans = [
            PreparedSubspan {
                start_sample: 0,
                end_sample: 3,
            },
            PreparedSubspan {
                start_sample: 3,
                end_sample: 6,
            },
        ];
        let midi = [
            RetainedMidiEvent {
                sample_offset: 3,
                channel: 0,
                message: RetainedMidiMessage::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            RetainedMidiEvent {
                sample_offset: 3,
                channel: 0,
                message: RetainedMidiMessage::Raw([0xB0, 1, 2]),
            },
        ];
        let bytes = 10 * std::mem::size_of::<clap_event_param_value>()
            + std::mem::size_of::<clap_event_note>()
            + std::mem::size_of::<clap_event_midi>();
        let total_bytes = checked_event_footprint(bytes, 0, 2, 64).unwrap();
        let mut exact = budget(12, bytes, 2, 128, 0);
        exact.max_total_bytes = total_bytes;
        assert!(prepare_parameter_events(6, &segments, &spans, &midi, exact, 12).is_ok());
        for (candidate, resource, required) in [
            (budget(11, bytes, 2, 128, 0), "records", 12),
            (budget(12, bytes - 1, 2, 128, 0), "event bytes", bytes),
            (budget(12, bytes, 1, 128, 0), "subspans", 2),
            (budget(12, bytes, 2, 127, 0), "subspan bytes", 128),
        ] {
            assert_eq!(
                prepare_parameter_events(6, &segments, &spans, &midi, candidate, 12).unwrap_err(),
                ClapAdapterError::EventPlanBudgetExceeded {
                    resource,
                    required,
                    capacity: match resource {
                        "records" => 11,
                        "event bytes" => bytes - 1,
                        "subspans" => 1,
                        _ => 127,
                    }
                }
            );
        }
        exact.max_total_bytes -= 1;
        assert_eq!(
            prepare_parameter_events(6, &segments, &spans, &midi, exact, 12).unwrap_err(),
            ClapAdapterError::EventPlanBudgetExceeded {
                resource: "total bytes",
                required: total_bytes,
                capacity: total_bytes - 1,
            }
        );
        assert_eq!(checked_event_footprint(usize::MAX, 1, 1, 64), None);
        assert_eq!(checked_event_footprint(1, 0, usize::MAX, 64), None);
        assert_eq!(checked_event_footprint(1, 0, 1, 3), None);
        assert_eq!(
            midi_abi_bytes(midi[0]),
            std::mem::size_of::<clap_event_note>()
        );
        assert_eq!(
            midi_abi_bytes(midi[1]),
            std::mem::size_of::<clap_event_midi>()
        );
    }

    #[test]
    fn parameter_and_midi_same_sample_order_is_stable() {
        let segments = [
            segment(7, 1, 3, 0.0, 1.0, ParameterSegmentCurve::Linear),
            segment(8, 1, 2, 0.5, 0.5, ParameterSegmentCurve::Step),
        ];
        let span = [PreparedSubspan {
            start_sample: 0,
            end_sample: 3,
        }];
        let plan =
            prepare_parameter_events(3, &segments, &span, &[], budget(4, usize::MAX, 1, 64, 0), 4)
                .unwrap();
        assert_eq!(
            plan.events()
                .iter()
                .filter(|event| event.sample_offset == 1)
                .map(|event| event.parameter_id)
                .collect::<Vec<_>>(),
            [7, 8]
        );
    }

    #[test]
    fn retained_pitch_bend_and_cc_become_raw_clap_midi_events() {
        let pitch_bend = clap_midi_event(RetainedMidiEvent {
            sample_offset: 17,
            channel: 0,
            message: RetainedMidiMessage::Raw([0xE0, 0x00, 0x40]),
        });
        assert_eq!(pitch_bend.header().time(), 17);
        assert_eq!(pitch_bend.data(), [0xE0, 0x00, 0x40]);

        let control_change = clap_midi_event(RetainedMidiEvent {
            sample_offset: 23,
            channel: 0,
            message: RetainedMidiMessage::Raw([0xB0, 64, 127]),
        });
        assert_eq!(control_change.header().time(), 23);
        assert_eq!(control_change.data(), [0xB0, 64, 127]);
    }
}

#[cfg(test)]
mod checked_chain_tests {
    use super::*;

    fn hostblock_chain() -> RetainedClapChain {
        let path = std::env::var_os("FLOAT_SELF_CLAP_PATH").expect("explicit same-WT fixture");
        RetainedClapChain::load(
            path,
            48_000,
            256,
            256,
            &[RetainedClapSpec {
                plugin_id: "dev.floatdaw.self-eq".into(),
                state: None,
                initial_parameters: vec![],
            }],
        )
        .unwrap()
    }

    #[test]
    #[ignore = "requires same-WT FLOAT_SELF_CLAP_PATH"]
    fn hostblock_input_matches_scalar_bits_and_rejects_invalid_admission() {
        let chain = hostblock_chain();
        let audio = (0..256)
            .map(|i| {
                (
                    f32::from_bits(0x8000_0000 + i),
                    f32::from_bits(0x3f00_0000 + i),
                )
            })
            .collect::<Vec<_>>();
        assert!(chain.begin_block(256));
        for (frame, &(left, right)) in audio.iter().enumerate() {
            assert!(chain.set_input_frame(frame, left, right));
        }
        let snapshot = || {
            (0..256)
                .map(|frame| {
                    let (left, right) = chain.output_frame(frame).unwrap();
                    (left.to_bits(), right.to_bits())
                })
                .collect::<Vec<_>>()
        };
        let scalar = snapshot();
        assert!(chain.begin_block(256));
        assert!(chain.set_input_block(audio.iter().copied()));
        assert_eq!(scalar, snapshot());
        assert!(!chain.set_input_block(audio[..255].iter().copied()));
        assert!(!chain.begin_block(257));
        assert!(!chain.set_input_block(audio.iter().copied()));
        assert!(chain.begin_block(7));
        assert!(chain.set_input_block(audio[..7].iter().copied()));
    }

    #[test]
    #[ignore = "release hosted input sanity timing; requires same-WT FLOAT_SELF_CLAP_PATH"]
    fn hostblock_input_microbenchmark() {
        let chains = (0..65).map(|_| hostblock_chain()).collect::<Vec<_>>();
        let input = (0..256)
            .map(|i| (i as f32, -(i as f32)))
            .collect::<Vec<_>>();
        for block_write in [false, true] {
            for _ in 0..5 {
                let start = std::time::Instant::now();
                for _ in 0..300 {
                    for chain in &chains {
                        assert!(chain.begin_block(256));
                        if block_write {
                            assert!(chain.set_input_block(input.iter().map(|&(left, right)| (
                                std::hint::black_box(left),
                                std::hint::black_box(right),
                            ))));
                        } else {
                            for (frame, &(left, right)) in input.iter().enumerate() {
                                assert!(chain.set_input_frame(
                                    frame,
                                    std::hint::black_box(left),
                                    std::hint::black_box(right)
                                ));
                            }
                        }
                    }
                }
                eprintln!(
                    "hostblock_input_block_write={block_write} ns_per_65x256_callback={}",
                    start.elapsed().as_nanos() / 300
                );
            }
        }
    }

    fn copy_failure<T: Copy>(value: T) -> (T, T) {
        (value, value)
    }

    #[test]
    #[ignore = "requires same-WT FLOAT_SELF_CLAP_PATH"]
    fn real_checked_chain_exact_member_busy_none_and_bool_controls() {
        let path = std::env::var_os("FLOAT_SELF_CLAP_PATH").expect("explicit same-WT fixture");
        let specs: Vec<_> = ["dev.floatdaw.self-eq", "dev.floatdaw.self-comp"]
            .into_iter()
            .map(|id| RetainedClapSpec {
                plugin_id: id.into(),
                state: None,
                initial_parameters: vec![],
            })
            .collect();
        let chain = RetainedClapChain::load(path, 48_000, 128, 256, &specs).unwrap();
        assert!(chain.start_processing());
        let input = || {
            assert!(chain.begin_block(128));
            for frame in 0..128 {
                assert!(chain.set_input_frame(frame, 0.1, -0.2));
            }
        };
        input();
        assert_eq!(chain.process_checked(), Ok(()));
        let output: Vec<_> = (0..128)
            .map(|frame| chain.output_frame(frame).unwrap())
            .collect();
        assert!(output.iter().all(|(l, r)| l.is_finite() && r.is_finite()));
        assert!(output.iter().any(|(l, r)| l.abs() > 1e-6 && r.abs() > 1e-6));
        input();
        assert!(chain.process());
        for index in [1, 0] {
            chain.processors[index].stop_processing();
            input();
            let failure = chain.process_checked().unwrap_err();
            assert_eq!(copy_failure(failure), (failure, failure));
            assert_eq!(
                failure,
                RetainedChainFailure {
                    processor_index: Some(index),
                    cause: RetainedChainFailureCause::ProcessorFailed
                }
            );
            input();
            assert!(!chain.process());
            assert!(chain.processors[index].start_processing());
            input();
            assert_eq!(chain.process_checked(), Ok(()));
        }
        chain.access.store(true, Ordering::Release);
        assert_eq!(
            chain.process_checked(),
            Err(RetainedChainFailure {
                processor_index: None,
                cause: RetainedChainFailureCause::Busy
            })
        );
        assert!(!chain.process());
        chain.access.store(false, Ordering::Release);
        input();
        assert_eq!(chain.process_checked(), Ok(()));
        // Each processed block needs new input.
        assert_eq!(
            chain.process_checked(),
            Err(RetainedChainFailure {
                processor_index: None,
                cause: RetainedChainFailureCause::BlockNotReady
            })
        );
        input();
        assert!(chain.process());
        chain.stop_processing();
    }
}
