//! Audited dynamic-loading boundary for external CLAP binaries.

#![deny(missing_docs)]

use std::cell::UnsafeCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use clack_extensions::latency::PluginLatency;
use clack_extensions::params::PluginParams;
use clack_extensions::state::PluginState;
use clack_host::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::prelude::*;
use clack_host::utils::Cookie;
use thiserror::Error;

/// Failure while loading or processing one CLAP binary.
#[derive(Debug, Error)]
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

/// Retained external CLAP instances plus preallocated block and event storage.
pub struct RetainedClapChain {
    processors: Vec<RetainedClapProcessor>,
    state: UnsafeCell<RetainedChainState>,
    access: AtomicBool,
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
            processors,
            access: AtomicBool::new(false),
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
        let processor = self
            .processors
            .get(processor)
            .ok_or(ClapAdapterError::InvalidCapacity)?;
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

    /// Clears one block and all pending events without allocating.
    pub fn begin_block(&self, frames: usize) -> bool {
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
            events.clear();
        }
        for events in &mut state.midi_events {
            events.clear();
        }
        self.access.store(false, Ordering::Release);
        true
    }

    /// Writes one input frame after `begin_block`.
    pub fn set_input_frame(&self, frame: usize, left: f32, right: f32) -> bool {
        if self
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

    /// Appends one ordered event for one retained instance.
    pub fn push_parameter_event(&self, processor: usize, event: RetainedParameterEvent) -> bool {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let valid = processor < state.events.len()
            && (event.sample_offset as usize) < state.frames
            && event.value.is_finite();
        let pushed = if valid {
            let events = &mut state.events[processor];
            if events.len() + state.midi_events[processor].len() < self.event_capacity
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
        if self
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

    /// Runs the complete chain in order. A failed foreign process leaves the block dry.
    pub fn process(&self) -> bool {
        if self
            .access
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        // SAFETY: guarded as in `begin_block`.
        let state = unsafe { &mut *self.state.get() };
        let frames = state.frames;
        let samples = frames.saturating_mul(2);
        state.dry[..samples].copy_from_slice(&state.audio[..samples]);
        let mut ok = true;
        for (index, processor) in self.processors.iter().enumerate() {
            if !processor.process_stereo_in_place(
                &mut state.audio[..samples],
                &state.events[index],
                &state.midi_events[index],
            ) {
                ok = false;
                break;
            }
        }
        if !ok {
            state.audio[..samples].copy_from_slice(&state.dry[..samples]);
        }
        self.access.store(false, Ordering::Release);
        ok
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
        })
    }

    /// Returns latency queried through the live CLAP host extension.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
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
