//! External CLAP hosting, exclusively for an isolated child process (ADR-0143).
use clack_extensions::{audio_ports::*, latency::*, note_ports::*, params::*, render::*, state::*};
use clack_host::{
    events::{
        UnknownEvent,
        event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent, TransportEvent},
        io::{OutputEventBuffer, TryPushError},
    },
    prelude::*,
    utils::Cookie,
};
use clap_sys::events::{CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI2};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

impl Notes {
    /// Whether this port accepts native CLAP notes.
    pub fn accepts_clap(&self) -> bool {
        self.dialects.contains(NoteDialects::CLAP)
    }
    /// Whether this port accepts MIDI 1 messages.
    pub fn accepts_midi(&self) -> bool {
        self.dialects.contains(NoteDialects::MIDI)
    }
}
const RESTART: u32 = 1 << 0;
const PROCESS: u32 = 1 << 1;
const CALLBACK: u32 = 1 << 2;
const LATENCY: u32 = 1 << 3;
const FLUSH: u32 = 1 << 4;
const RESCAN: u32 = 1 << 5;
const DIRTY: u32 = 1 << 6;
const CLEAR: u32 = 1 << 7;

/// Coalesced host requests. Drain on main, never block the audio worker.
#[derive(Debug, Clone, Copy)]
pub struct Requests(u32);
impl Requests {
    /// Whether the plugin requested `restart` since the last drain.
    pub fn restart(self) -> bool {
        self.0 & RESTART != 0
    }
    /// Whether the plugin requested `process` since the last drain.
    pub fn process(self) -> bool {
        self.0 & PROCESS != 0
    }
    /// Whether the plugin requested `callback` since the last drain.
    pub fn callback(self) -> bool {
        self.0 & CALLBACK != 0
    }
    /// Whether the plugin requested `latency` since the last drain.
    pub fn latency(self) -> bool {
        self.0 & LATENCY != 0
    }
    /// Whether the plugin requested `flush` since the last drain.
    pub fn flush(self) -> bool {
        self.0 & FLUSH != 0
    }
    /// Whether the plugin requested `rescan` since the last drain.
    pub fn rescan(self) -> bool {
        self.0 & RESCAN != 0
    }
    /// Whether the plugin requested `dirty` since the last drain.
    pub fn dirty(self) -> bool {
        self.0 & DIRTY != 0
    }
    /// Whether the plugin requested `clear` since the last drain.
    pub fn clear(self) -> bool {
        self.0 & CLEAR != 0
    }
}
#[derive(Clone, Default)]
struct Signals(Arc<AtomicU32>);
impl Signals {
    fn mark(&self, bit: u32) {
        self.0.fetch_or(bit, Ordering::Release);
    }
}
impl SharedHandler<'_> for Signals {
    fn request_restart(&self) {
        self.mark(RESTART)
    }
    fn request_process(&self) {
        self.mark(PROCESS)
    }
    fn request_callback(&self) {
        self.mark(CALLBACK)
    }
}
impl MainThreadHandler<'_> for Signals {}
impl HostLatencyImpl for Signals {
    fn changed(&mut self) {
        self.mark(LATENCY)
    }
}
impl HostParamsImplShared for Signals {
    fn request_flush(&self) {
        self.mark(FLUSH)
    }
}
impl HostParamsImplMainThread for Signals {
    fn rescan(&mut self, _: ParamRescanFlags) {
        self.mark(RESCAN)
    }
    fn clear(&mut self, _: ClapId, _: ParamClearFlags) {
        self.mark(CLEAR)
    }
}
impl HostStateImpl for Signals {
    fn mark_dirty(&mut self) {
        self.mark(DIRTY)
    }
}
struct Host;
impl HostHandlers for Host {
    type Shared<'a> = Signals;
    type MainThread<'a> = Signals;
    type AudioProcessor<'a> = ();
    fn declare_extensions(b: &mut HostExtensions<Self>, _: &Signals) {
        b.register::<HostLatency>()
            .register::<HostParams>()
            .register::<HostState>();
    }
}
/// Main-thread owner. Field order keeps the library loaded through destruction.
pub struct ChildClapInstance {
    instance: PluginInstance<Host>,
    signals: Signals,
    _entry: PluginEntry,
}
/// Plain parameter domain, keyed by stable CLAP ID.
#[derive(Debug, Clone)]
pub struct Parameter {
    /// Stable ID.
    pub id: u32,
    /// Display name.
    pub name: String,
    /// Lower bound.
    pub min: f64,
    /// Upper bound.
    pub max: f64,
    /// Factory default.
    pub default: f64,
    /// Not writable.
    pub readonly: bool,
    /// Integer steps.
    pub stepped: bool,
    /// Allows automation.
    pub automatable: bool,
}
/// Audio bus in native index order.
#[derive(Debug, Clone)]
pub struct Port {
    /// Port ID.
    pub id: u32,
    /// Mono or stereo width.
    pub channels: usize,
    /// Main rather than auxiliary.
    pub main: bool,
}
/// Native note port.
#[derive(Debug, Clone)]
pub struct Notes {
    /// Port ID.
    pub id: u32,
    /// Supported note protocols.
    pub dialects: NoteDialects,
    /// Preferred protocol.
    pub preferred: Option<NoteDialect>,
}
/// Contract refreshed for every activation.
#[derive(Debug, Clone)]
pub struct Layout {
    /// Audio inputs.
    pub inputs: Vec<Port>,
    /// Audio outputs.
    pub outputs: Vec<Port>,
    /// Note inputs.
    pub note_inputs: Vec<Notes>,
    /// Note outputs.
    pub note_outputs: Vec<Notes>,
    /// Plain parameters.
    pub params: Vec<Parameter>,
    /// Intrinsic samples after activation.
    pub latency: u32,
}
type Result<T> = std::result::Result<T, &'static str>;
impl ChildClapInstance {
    /// Load only the exact raw ID from a resolver-selected path in the child.
    pub fn open(path: &Path, id: &str) -> Result<Self> {
        if id.trim().is_empty() {
            return Err("empty descriptor ID");
        }
        // SAFETY: as in scan.rs, execute only in the isolated process. The instance
        // and its processor retain the library; the extra entry is released last.
        let entry = unsafe { PluginEntry::load(path) }.map_err(|_| "CLAP load failed")?;
        let factory = entry.get_plugin_factory().ok_or("missing factory")?;
        let descriptor = factory
            .plugin_descriptors()
            .find(|d| d.id().is_some_and(|v| v.to_bytes() == id.as_bytes()))
            .ok_or("descriptor ID not found")?;
        let info = HostInfo::new(
            "Float DAW",
            "Float DAW",
            "https://github.com/ALG-SIT/floatDAW",
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|_| "host info")?;
        let signals = Signals::default();
        let shared = signals.clone();
        let instance = PluginInstance::<Host>::new(
            move |_| shared,
            |s| s.clone(),
            &entry,
            descriptor.id().ok_or("missing ID")?,
            &info,
        )
        .map_err(|_| "creation failed")?;
        Ok(Self {
            instance,
            signals,
            _entry: entry,
        })
    }
    /// Atomically consume the pending flags.
    pub fn take_requests(&self) -> Requests {
        Requests(self.signals.0.swap(0, Ordering::AcqRel))
    }
    /// Deliver a requested main-thread callback.
    pub fn callback(&mut self) {
        self.instance.call_on_main_thread_callback()
    }
    /// Query a plain value on main, including a read-only meter.
    pub fn value(&mut self, id: u32) -> Option<f64> {
        if id == u32::MAX {
            return None;
        }
        let mut h = self.instance.plugin_handle();
        h.get_extension::<PluginParams>()?
            .get_value(&mut h, ClapId::new(id))
            .filter(|v| v.is_finite())
    }
    /// Query the active instance after restoring state.
    pub fn latency(&mut self) -> u32 {
        let mut h = self.instance.plugin_handle();
        h.get_extension::<PluginLatency>()
            .map_or(0, |ext| ext.get(&mut h))
    }
    /// Request offline processing before activation; false means no extension.
    pub fn enable_offline(&mut self) -> Result<bool> {
        let mut h = self.instance.plugin_handle();
        let Some(ext) = h.get_extension::<PluginRender>() else {
            return Ok(false);
        };
        if ext.has_realtime_requirement(&mut h) {
            return Err("hard realtime required");
        }
        ext.set(&mut h, RenderMode::Offline)
            .map_err(|_| "offline mode rejected")?;
        Ok(true)
    }
    /// Save at a quiescent boundary. Absence is distinct from rejection.
    pub fn save(&mut self) -> Result<Vec<u8>> {
        self.save_optional()?.ok_or("state unavailable")
    }
    /// Returns None only when the plug-in exposes no state extension.
    pub fn save_optional(&mut self) -> Result<Option<Vec<u8>>> {
        let mut h = self.instance.plugin_handle();
        let Some(state) = h.get_extension::<PluginState>() else {
            return Ok(None);
        };
        let mut data = Vec::new();
        state
            .save(&mut h, &mut data)
            .map_err(|_| "state save rejected")?;
        Ok(Some(data))
    }
    /// Restore with the audio worker parked.
    pub fn load(&mut self, mut data: &[u8]) -> Result<()> {
        let mut h = self.instance.plugin_handle();
        h.get_extension::<PluginState>()
            .ok_or("state unavailable")?
            .load(&mut h, &mut data)
            .map_err(|_| "state load rejected")
    }
    fn ports(&mut self, input: bool) -> Result<Vec<Port>> {
        let mut h = self.instance.plugin_handle();
        let ext = h
            .get_extension::<PluginAudioPorts>()
            .ok_or("missing audio ports")?;
        let count = ext.count(&mut h, input);
        if count > 16 {
            return Err("too many audio buses");
        }
        if !input && count == 0 {
            return Err("no audio output");
        }
        let mut buf = AudioPortInfoBuffer::default();
        let mut ports = Vec::new();
        for i in 0..count {
            let p = ext
                .get(&mut h, i, input, &mut buf)
                .ok_or("invalid audio port")?;
            if !(1..=2).contains(&p.channel_count) {
                return Err("only mono/stereo buses supported");
            }
            let main = p.flags.contains(AudioPortFlags::IS_MAIN);
            // CLAP allows a direction without a main port (a synth with only a
            // sidechain input). When one exists it must be the first.
            if (main && i != 0) || ports.iter().any(|v: &Port| v.id == p.id.get()) {
                return Err("invalid main bus or duplicate port");
            }
            ports.push(Port {
                id: p.id.get(),
                channels: p.channel_count as usize,
                main,
            });
        }
        Ok(ports)
    }
    fn notes(&mut self, input: bool) -> Result<Vec<Notes>> {
        let mut h = self.instance.plugin_handle();
        let Some(ext) = h.get_extension::<PluginNotePorts>() else {
            return Ok(vec![]);
        };
        let mut buf = NotePortInfoBuffer::default();
        let count = ext.count(&mut h, input);
        if count > i16::MAX as u32 {
            return Err("too many note ports");
        }
        (0..count)
            .map(|i| {
                let p = ext
                    .get(&mut h, i, input, &mut buf)
                    .ok_or("invalid note port")?;
                if input
                    && !p
                        .supported_dialects
                        .intersects(NoteDialects::CLAP | NoteDialects::MIDI)
                {
                    return Err("unsupported note dialect");
                }
                Ok(Notes {
                    id: p.id.get(),
                    dialects: p.supported_dialects,
                    preferred: p.preferred_dialect,
                })
            })
            .collect()
    }
    fn parameters(&mut self) -> Result<Vec<Parameter>> {
        let mut h = self.instance.plugin_handle();
        let Some(ext) = h.get_extension::<PluginParams>() else {
            return Ok(vec![]);
        };
        let count = ext.count(&mut h);
        if count > 4096 {
            return Err("too many parameters");
        }
        let mut buf = ParamInfoBuffer::new();
        let mut params = Vec::new();
        for i in 0..count {
            let p = ext
                .get_info(&mut h, i, &mut buf)
                .ok_or("invalid parameter")?;
            if ![p.min_value, p.max_value, p.default_value]
                .iter()
                .all(|v| (*v as f32).is_finite())
                || !(p.min_value..=p.max_value).contains(&p.default_value)
                || params.iter().any(|v: &Parameter| v.id == p.id.get())
            {
                return Err("invalid domain or duplicate parameter");
            }
            params.push(Parameter {
                id: p.id.get(),
                name: String::from_utf8_lossy(p.name).into_owned(),
                min: p.min_value,
                max: p.max_value,
                default: p.default_value,
                readonly: p.flags.contains(ParamInfoFlags::IS_READONLY),
                stepped: p.flags.contains(ParamInfoFlags::IS_STEPPED),
                automatable: p.flags.contains(ParamInfoFlags::IS_AUTOMATABLE),
            });
        }
        Ok(params)
    }
    /// Re-enumerate while inactive, then query latency only after activation.
    pub fn activate(&mut self, rate: f64, frames: u32, capacity: usize) -> Result<Stopped> {
        if self.instance.is_active()
            || !rate.is_finite()
            || rate <= 0.
            || !(1..=1024).contains(&frames)
            || !(1..=65536).contains(&capacity)
        {
            return Err("invalid activation");
        }
        let mut layout = Layout {
            inputs: self.ports(true)?,
            outputs: self.ports(false)?,
            note_inputs: self.notes(true)?,
            note_outputs: self.notes(false)?,
            params: self.parameters()?,
            latency: 0,
        };
        let processor = self
            .instance
            .activate(
                |_, _| (),
                PluginAudioConfiguration {
                    sample_rate: rate,
                    min_frames_count: 1,
                    max_frames_count: frames,
                },
            )
            .map_err(|_| "activate failed")?;
        let mut h = self.instance.plugin_handle();
        if let Some(ext) = h.get_extension::<PluginLatency>() {
            layout.latency = ext.get(&mut h);
        }
        Ok(Stopped {
            processor,
            layout,
            frames: frames as usize,
            capacity,
            time: 0,
        })
    }
    /// Consume the stopped processor on its originating main thread.
    pub fn deactivate(&mut self, s: Stopped) -> Result<()> {
        if !s.processor.matches(&self.instance) {
            return Err("wrong instance");
        }
        self.instance.deactivate(s.processor);
        Ok(())
    }
}
/// Transfer token; owns no audio pointer tables.
pub struct Stopped {
    processor: StoppedPluginAudioProcessor<Host>,
    layout: Layout,
    frames: usize,
    capacity: usize,
    /// Steady time of the next block. Stopping does not rewind it.
    time: u64,
}
impl Stopped {
    /// Inspect the negotiated contract before transfer.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
}

/// A sample-accurate input (offset, payload). Notes use port index, channel, key and velocity.
#[derive(Clone, Copy)]
pub enum Input {
    /// Offset, stable ID, plain value.
    Param(u32, u32, f64),
    /// Offset, port, channel, key, velocity (None for release).
    Note(u32, u16, u16, u16, Option<f64>),
    /// Offset, port, MIDI 1 bytes.
    Midi(u32, u16, [u8; 3]),
}
struct Out {
    buffer: EventBuffer,
    capacity: usize,
    failed: bool,
    dropped: u32,
}
impl OutputEventBuffer for Out {
    fn try_push(&mut self, event: &UnknownEvent) -> std::result::Result<(), TryPushError> {
        // EventBuffer reserves room for transport-sized records. Never retain a
        // foreign SysEx payload pointer or copy an unbounded extension record.
        // Match the raw type: clack 0.1.0 does not classify parameter gestures.
        let header = event.header().as_raw();
        let supported = header.space_id == CLAP_CORE_EVENT_SPACE_ID
            && (header.type_ <= CLAP_EVENT_MIDI || header.type_ == CLAP_EVENT_MIDI2)
            && event.as_bytes().len() <= size_of::<TransportEvent>();
        if !supported {
            // Refuse the record but keep the block: its audio is still valid.
            self.dropped = self.dropped.saturating_add(1);
            return Err(TryPushError::new());
        }
        if self.buffer.len() as usize >= self.capacity {
            self.failed = true;
            return Err(TryPushError::new());
        }
        self.buffer.push(event);
        Ok(())
    }
}
struct Buses {
    ports: AudioPorts,
    data: Vec<Vec<Vec<f32>>>,
}
impl Buses {
    fn new(ports: &[Port], frames: usize) -> Self {
        Self {
            ports: AudioPorts::with_capacity(ports.iter().map(|p| p.channels).sum(), ports.len()),
            data: ports
                .iter()
                .map(|p| vec![vec![0.; frames]; p.channels])
                .collect(),
        }
    }
}
/// Started audio-side owner. Build and stop outside the processing loop.
pub struct ChildClapProcessor {
    processor: StartedPluginAudioProcessor<Host>,
    layout: Layout,
    frames: usize,
    inputs: Buses,
    outputs: Buses,
    events: EventBuffer,
    out: Out,
    time: u64,
}
impl Stopped {
    /// Allocate scratch on the worker before starting. Failure returns the token.
    pub fn start(self) -> std::result::Result<ChildClapProcessor, Box<Self>> {
        let Self {
            processor,
            layout,
            frames,
            capacity,
            time,
        } = self;
        let inputs = Buses::new(&layout.inputs, frames);
        let outputs = Buses::new(&layout.outputs, frames);
        let events = EventBuffer::with_capacity(capacity);
        let out = Out {
            buffer: EventBuffer::with_capacity(capacity),
            capacity,
            failed: false,
            dropped: 0,
        };
        match processor.start_processing() {
            Ok(processor) => Ok(ChildClapProcessor {
                processor,
                layout,
                frames,
                inputs,
                outputs,
                events,
                out,
                time,
            }),
            Err(err) => Err(Box::new(Self {
                processor: err.into_stopped_processor(),
                layout,
                frames,
                capacity,
                time,
            })),
        }
    }
}
impl ChildClapProcessor {
    /// Deliver a Plain value on the active audio thread without advancing time.
    pub fn flush_parameter(&mut self, id: u32, value: f64) -> Result<()> {
        self.prepare(1, &[Input::Param(0, id, value)])?;
        let mut h = self.processor.plugin_handle();
        let params = h.get_extension::<PluginParams>().ok_or("missing params")?;
        self.out.buffer.clear();
        self.out.failed = false;
        self.out.dropped = 0;
        params.flush_active(
            &mut h,
            &InputEvents::from_buffer(&self.events),
            &mut OutputEvents::from_buffer(&mut self.out),
        );
        Ok(())
    }
    /// Clear voices and plugin delay lines at a block boundary.
    pub fn reset(&mut self) {
        self.processor.reset();
        self.time = 0;
    }
    /// Return ownership for deactivation on main.
    pub fn stop(self) -> Stopped {
        Stopped {
            processor: self.processor.stop_processing(),
            layout: self.layout,
            frames: self.frames,
            capacity: self.out.capacity,
            time: self.time,
        }
    }
    /// Planar output from the last successful block. Read only the processed prefix.
    pub fn output(&self, bus: usize, channel: usize) -> &[f32] {
        &self.outputs.data[bus][channel]
    }
    /// Bounded plugin events, valid until the next block.
    pub fn events(&self) -> &EventBuffer {
        &self.out.buffer
    }
    /// Plugin events refused in the last block: SysEx, foreign event spaces and
    /// oversized records. They do not fail the block.
    pub fn dropped(&self) -> u32 {
        self.out.dropped
    }
    fn prepare(&mut self, frames: usize, events: &[Input]) -> Result<()> {
        if events.len() > self.out.capacity {
            return Err("input event overflow");
        }
        self.events.clear();
        let mut previous = 0;
        for &event in events {
            let t = match event {
                Input::Param(t, ..) | Input::Note(t, ..) | Input::Midi(t, ..) => t,
            };
            if t < previous || t as usize >= frames {
                return Err("invalid offset");
            };
            previous = t;
            match event {
                Input::Param(_, id, value) => {
                    let p = self
                        .layout
                        .params
                        .iter()
                        .find(|p| p.id == id)
                        .ok_or("unknown parameter")?;
                    if p.readonly
                        || !(p.min..=p.max).contains(&value)
                        || (p.stepped && value.fract() != 0.)
                    {
                        return Err("invalid parameter value");
                    }
                    self.events.push(&ParamValueEvent::new(
                        t,
                        ClapId::new(id),
                        Pckn::match_all(),
                        value,
                        Cookie::empty(),
                    ));
                }
                Input::Note(_, port, ch, key, velocity) => {
                    if ch > 15 || key > 127 || !self.supports(port, NoteDialects::CLAP) {
                        return Err("invalid note");
                    }
                    let target = Pckn::new(port, ch, key, clack_host::events::Match::All);
                    if let Some(v) = velocity {
                        if !(0.0..=1.0).contains(&v) {
                            return Err("invalid velocity");
                        }
                        self.events.push(&NoteOnEvent::new(t, target, v));
                    } else {
                        self.events.push(&NoteOffEvent::new(t, target, 0.));
                    }
                }
                Input::Midi(_, port, data) => {
                    if !self.supports(port, NoteDialects::MIDI) {
                        return Err("invalid MIDI port");
                    }
                    self.events.push(&MidiEvent::new(t, port, data));
                }
            }
        }
        Ok(())
    }
    fn supports(&self, port: u16, dialect: NoteDialects) -> bool {
        self.layout
            .note_inputs
            .get(port as usize)
            .is_some_and(|p| p.dialects.contains(dialect))
    }
    /// Process planar channels flattened in port order. Missing trailing inputs
    /// (including disconnected auxiliaries) are silent. No dummy instrument bus.
    pub fn process(
        &mut self,
        frames: usize,
        channels: &[&[f32]],
        events: &[Input],
    ) -> Result<ProcessStatus> {
        if frames == 0 || frames > self.frames {
            return Err("invalid block size");
        }
        self.prepare(frames, events)?;
        let mut src = channels.iter();
        for channel in self.inputs.data.iter_mut().flatten() {
            match src.next() {
                Some(x) => {
                    channel[..frames].copy_from_slice(x.get(..frames).ok_or("short channel")?)
                }
                None => channel[..frames].fill(0.),
            }
        }
        if src.next().is_some() {
            return Err("too many channels");
        }
        for channel in self.outputs.data.iter_mut().flatten() {
            channel[..frames].fill(0.)
        }
        let input = self
            .inputs
            .ports
            .with_input_buffers(self.inputs.data.iter_mut().map(|bus| {
                AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_input_only(
                        bus.iter_mut()
                            .map(|c| InputChannel::variable(&mut c[..frames])),
                    ),
                }
            }));
        let mut output = self
            .outputs
            .ports
            .with_output_buffers(self.outputs.data.iter_mut().map(|bus| AudioPortBuffer {
                latency: 0,
                channels: AudioPortBufferType::f32_output_only(
                    bus.iter_mut().map(|c| &mut c[..frames]),
                ),
            }));
        self.out.buffer.clear();
        self.out.failed = false;
        self.out.dropped = 0;
        let status = self.processor.process(
            &input,
            &mut output,
            &InputEvents::from_buffer(&self.events),
            &mut OutputEvents::from_buffer(&mut self.out),
            Some(self.time),
            None,
        );
        // The plugin saw this block even when it reports an error.
        self.time = self.time.wrapping_add(frames as u64);
        let status = status.map_err(|_| "process failed")?;
        if self.out.failed {
            return Err("output event overflow");
        }
        Ok(status)
    }
}
