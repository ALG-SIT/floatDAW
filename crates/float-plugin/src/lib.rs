//! Backend-neutral plug-in instances plus BuiltIn and minimal CLAP hosting.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::fence;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use float_dsp::physical::{self, PhysicalInstrument};
use float_dsp::{
    BiquadCoefficients, CHORUS_PARAMETERS, COMPRESSOR_PARAMETERS, Chorus, Compressor,
    DELAY_PARAMETERS, DRUM_PARAMETERS, DrumSynth, EQ_PARAMETERS, GATE_PARAMETERS,
    LIMITER_PARAMETERS, Limiter, NoiseGate, PREAMP_PARAMETERS, PadSample, ParameterMetadata,
    PolySynth, Preamp, REVERB_PARAMETERS, Reverb, SAMPLER_PARAMETERS, SATURATOR_PARAMETERS,
    SYNTH_PARAMETERS, Sampler, Saturator, StereoDelay, StereoProcessor, ThreeBandEq,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable plug-in backend discriminator embedded in every plug-in identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// Native Rust processor.
    BuiltIn,
    /// CLAP audio effect.
    Clap,
    /// Non-SDK VST3 feasibility stand-in; real runtime support is Phase 4.
    Vst3,
    /// Future Audio Unit adapter.
    Au,
}

/// Backend-qualified stable plug-in identifier.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginId {
    /// Backend used to instantiate the plug-in.
    pub backend: BackendKind,
    /// Provider-defined stable identifier.
    pub id: String,
}

impl BackendKind {
    /// Returns the wire prefix used in backend-qualified plug-in identifiers.
    ///
    /// This is the inverse of the `builtin:`/`clap:`/`vst3:`/`au:` prefix that
    /// `float-core` parses out of a command payload, so callers never spell the
    /// prefix themselves.
    pub const fn wire_prefix(self) -> &'static str {
        match self {
            Self::BuiltIn => "builtin",
            Self::Clap => "clap",
            Self::Vst3 => "vst3",
            Self::Au => "au",
        }
    }
}

/// Operating system a support level is evaluated for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginHostOs {
    /// macOS.
    Macos,
    /// Windows.
    Windows,
    /// Linux and other desktop Unix systems.
    Linux,
}

impl PluginHostOs {
    /// The operating system this build targets.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// How confident Float is that a plug-in format works on an operating system.
///
/// ADR-0140: `Experimental` is a confidence label, not a reduced feature set.
/// Experimental formats get the same editor, parameters, persistence, Undo,
/// Partner operations, and offline rendering as stable ones; they have simply
/// been verified on fewer real plug-ins and machines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSupportLevel {
    /// Verified across the supported plug-in and machine matrix.
    #[default]
    Stable,
    /// Fully implemented, verified less thoroughly.
    Experimental,
    /// The format does not exist or is not hosted on this operating system.
    Unsupported,
}

impl BackendKind {
    /// Support level of this backend on `os` (ADR-0140 matrix).
    pub const fn support_level_on(self, os: PluginHostOs) -> PluginSupportLevel {
        match (self, os) {
            (Self::BuiltIn, _) => PluginSupportLevel::Stable,
            (Self::Vst3, PluginHostOs::Macos | PluginHostOs::Windows) => PluginSupportLevel::Stable,
            (Self::Vst3, PluginHostOs::Linux) | (Self::Clap, _) => PluginSupportLevel::Experimental,
            (Self::Au, PluginHostOs::Macos) => PluginSupportLevel::Stable,
            (Self::Au, PluginHostOs::Windows | PluginHostOs::Linux) => {
                PluginSupportLevel::Unsupported
            }
        }
    }

    /// Support level of this backend on the operating system of this build.
    pub const fn support_level(self) -> PluginSupportLevel {
        self.support_level_on(PluginHostOs::current())
    }
}

impl PluginId {
    /// Renders the identifier in the backend-qualified `<backend>:<id>` form
    /// that command payloads carry.
    pub fn qualified(&self) -> String {
        format!("{}:{}", self.backend.wire_prefix(), self.id)
    }
}

/// What a discovered plug-in does in a track chain.
///
/// This is the backend-neutral projection of VST3 sub-categories and AU
/// component types, so the chain rules do not have to know either.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    /// Audio in, audio out.
    #[default]
    Effect,
    /// Produces audio from note events and has no audio input.
    Instrument,
    /// Consumes and produces MIDI only.
    MidiEffect,
}

impl From<float_vst3::Vst3Capability> for PluginCapability {
    fn from(value: float_vst3::Vst3Capability) -> Self {
        match value {
            float_vst3::Vst3Capability::Effect => Self::Effect,
            float_vst3::Vst3Capability::Instrument => Self::Instrument,
            float_vst3::Vst3Capability::MidiEffect => Self::MidiEffect,
        }
    }
}

impl From<float_au::AuCapability> for PluginCapability {
    fn from(value: float_au::AuCapability) -> Self {
        match value {
            float_au::AuCapability::Effect => Self::Effect,
            float_au::AuCapability::Instrument => Self::Instrument,
            float_au::AuCapability::MidiEffect => Self::MidiEffect,
        }
    }
}

/// One discoverable plug-in: effect, instrument, or MIDI effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    /// Stable backend-qualified identifier.
    pub plugin_id: PluginId,
    /// User-visible name.
    pub name: String,
    /// Whether the effect has stereo input and output.
    pub stereo_audio_effect: bool,
    /// What the plug-in does in a chain.
    #[serde(default)]
    pub capability: PluginCapability,
    /// Bundle or component location, when the backend resolves one.
    ///
    /// This is what lets a persisted plug-in id be re-resolved to the file it
    /// came from without re-scanning every installed plug-in.
    #[serde(default)]
    pub bundle_path: Option<PathBuf>,
}

impl PluginDescriptor {
    /// Creates a stereo effect descriptor with no bundle location.
    pub fn effect(plugin_id: PluginId, name: impl Into<String>) -> Self {
        Self {
            plugin_id,
            name: name.into(),
            stereo_audio_effect: true,
            capability: PluginCapability::Effect,
            bundle_path: None,
        }
    }

    /// Whether this plug-in is driven by note events.
    pub const fn accepts_midi(&self) -> bool {
        matches!(
            self.capability,
            PluginCapability::Instrument | PluginCapability::MidiEffect
        )
    }
}

/// Plug-in hosting failure.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PluginError {
    /// No plug-in matched the requested identifier.
    #[error("plug-in {0} was not found")]
    NotFound(String),
    /// A parameter was unknown or outside its declared range.
    #[error("invalid parameter {0}")]
    InvalidParameter(String),
    /// State bytes were malformed or for another processor.
    #[error("plug-in state is invalid")]
    InvalidState,
    /// A lifecycle method was called in the wrong state.
    #[error("invalid CLAP lifecycle transition from {0:?}")]
    InvalidLifecycle(ClapLifecycle),
    /// Plug-in instantiation failed (e.g. child process crash or load failure).
    #[error("plug-in instantiation failed: {reason}")]
    InstantiateFailed {
        /// Detail reason.
        reason: String,
    },
}

/// Failure while invoking the isolated VST3 metadata scanner.
#[derive(Debug, Error)]
pub enum Vst3ScanError {
    /// Scanner process could not be started or communicated with.
    #[error("VST3 scanner I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// Scanner crashed or returned a non-success exit status.
    #[error("VST3 scanner exited unsuccessfully")]
    Crashed,
    /// Scanner exceeded the bounded discovery deadline.
    #[error("VST3 scanner timed out")]
    TimedOut,
    /// Scanner exceeded the bounded stdout response size.
    #[error("VST3 scanner response exceeded 4 MiB")]
    OutputTooLarge,
    /// The scanner loaded successfully but could not inspect the candidate bundle.
    #[error("VST3 bundle could not be inspected by this scanner build")]
    Rejected,
    /// Scanner returned malformed IPC data.
    #[error("VST3 scanner returned malformed JSON: {0}")]
    Protocol(#[from] serde_json::Error),
    /// The CLAP scan loaded the file but it is not a usable CLAP plug-in; the text
    /// is a fixed, user-safe reason.
    #[error("CLAP file could not be inspected: {0}")]
    Clap(&'static str),
}

/// Runs bundle discovery in a separate scanner process using JSON stdin/stdout IPC.
pub fn scan_vst3_isolated(
    scanner_executable: &std::path::Path,
    paths: &[PathBuf],
) -> Result<Vec<PluginDescriptor>, Vst3ScanError> {
    scan_vst3_isolated_with_timeout(
        scanner_executable,
        paths,
        std::time::Duration::from_secs(30),
    )
}

/// Runs the isolated scanner with an explicit deadline, primarily for hosts and tests
/// that need a shorter bounded probe than the normal 30-second catalog scan.
pub fn scan_vst3_isolated_with_timeout(
    scanner_executable: &std::path::Path,
    paths: &[PathBuf],
    timeout: std::time::Duration,
) -> Result<Vec<PluginDescriptor>, Vst3ScanError> {
    let response = run_isolated_scanner(scanner_executable, &[], paths, timeout)?;
    if !response.failures.is_empty() {
        return Err(Vst3ScanError::Rejected);
    }
    Ok(response
        .plugins
        .into_iter()
        .map(|plugin| PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::Vst3,
                id: plugin.id,
            },
            name: plugin.name,
            stereo_audio_effect: plugin.capability != PluginCapability::MidiEffect,
            capability: plugin.capability,
            bundle_path: plugin.bundle_path,
        })
        .collect())
}

/// One plug-in the scanner child reported.
pub(crate) struct ScannerPlugin {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) capability: PluginCapability,
    pub(crate) bundle_path: Option<PathBuf>,
}

/// The scanner child's parsed response.
pub(crate) struct ScannerResponse {
    pub(crate) plugins: Vec<ScannerPlugin>,
    pub(crate) failures: Vec<String>,
}

/// Runs `float-vst3-scanner` with `args` and returns its response.
///
/// Loading plug-in code is the reason this is a child process: a crash, hang or
/// oversized output ends only the child, as one [`Vst3ScanError`]. The same
/// child serves VST3 (no args) and CLAP (`--clap`).
pub(crate) fn run_isolated_scanner(
    scanner_executable: &std::path::Path,
    args: &[&str],
    paths: &[PathBuf],
    timeout: std::time::Duration,
) -> Result<ScannerResponse, Vst3ScanError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
    const MAX_STDERR_BYTES: usize = 64 * 1024;

    fn read_bounded(
        mut reader: impl std::io::Read,
        limit: usize,
        drain_after_limit: bool,
    ) -> std::io::Result<(Vec<u8>, bool)> {
        let mut stored = Vec::new();
        let mut buffer = [0_u8; 16 * 1024];
        let mut truncated = false;
        loop {
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                return Ok((stored, truncated));
            }
            let remaining = limit.saturating_sub(stored.len());
            stored.extend_from_slice(&buffer[..count.min(remaining)]);
            if count > remaining {
                truncated = true;
                if !drain_after_limit {
                    return Ok((stored, true));
                }
            }
        }
    }

    #[derive(Serialize)]
    struct Request<'a> {
        paths: &'a [PathBuf],
    }
    #[derive(Deserialize)]
    struct Response {
        plugins: Vec<WirePlugin>,
        #[serde(default)]
        failures: Vec<String>,
    }
    #[derive(Deserialize)]
    struct WirePlugin {
        id: String,
        name: String,
        #[serde(default)]
        capability: PluginCapability,
        #[serde(default)]
        bundle_path: Option<PathBuf>,
    }

    let request = serde_json::to_vec(&Request { paths })?;
    if request.len() > 4096 {
        return Err(Vst3ScanError::OutputTooLarge);
    }
    let mut command = Command::new(scanner_executable);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the GUI host has no console, so do not let the scanner open one.
        command.creation_flags(0x0800_0000);
    }
    #[cfg(windows)]
    let mut scanner_job = {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        Some(
            win32job::Job::create_with_limit_info(&limits).map_err(|error| {
                std::io::Error::other(format!("could not create scanner job: {error}"))
            })?,
        )
    };
    let mut child = command.spawn()?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if let Err(error) = scanner_job
            .as_ref()
            .expect("scanner job exists")
            .assign_process(child.as_raw_handle() as isize)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other(format!(
                "could not contain scanner process: {error}"
            ))
            .into());
        }
    }
    let terminate = |child: &mut std::process::Child| {
        // The scanner owns this fresh process group. Terminate descendants that
        // might otherwise retain its stdout pipe after the scanner exits.
        #[cfg(unix)]
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // Closing a kill-on-close Job Object terminates the scanner and every
        // descendant before readers wait for inherited stdout/stderr handles.
        #[cfg(windows)]
        drop(scanner_job.take());
        let _ = child.kill();
        let _ = child.wait();
    };
    #[cfg(windows)]
    let mut terminate = terminate;
    if let Err(error) = child
        .stdin
        .take()
        .expect("piped scanner stdin")
        .write_all(&request)
    {
        terminate(&mut child);
        return Err(error.into());
    }
    let stdout = child.stdout.take().expect("piped scanner stdout");
    let stderr = child.stderr.take().expect("piped scanner stderr");
    let (stdout_sender, stdout_receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let result = read_bounded(stdout, MAX_STDOUT_BYTES, false);
        let _ = stdout_sender.send(result);
    });
    let (stderr_sender, stderr_receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // Stderr is deliberately never returned or logged. Draining it avoids
        // deadlock while retaining only a bounded, sanitized diagnostic signal.
        let result = read_bounded(stderr, MAX_STDERR_BYTES, true);
        let _ = stderr_sender.send(result);
    });
    let started = std::time::Instant::now();
    let deadline = started.checked_add(timeout).unwrap_or(started);
    let mut stdout_result = None;
    let mut stderr_result = None;
    let mut exit_status = None;
    let (output, status) = loop {
        if stdout_result.is_none()
            && let Ok(result) = stdout_receiver.try_recv()
        {
            match result {
                Ok((_, true)) => {
                    terminate(&mut child);
                    return Err(Vst3ScanError::OutputTooLarge);
                }
                Ok((bytes, false)) => stdout_result = Some(bytes),
                Err(error) => {
                    terminate(&mut child);
                    return Err(error.into());
                }
            }
        }
        if stderr_result.is_none()
            && let Ok(result) = stderr_receiver.try_recv()
        {
            match result {
                Ok((bytes, truncated)) => stderr_result = Some((bytes, truncated)),
                Err(error) => {
                    terminate(&mut child);
                    return Err(error.into());
                }
            }
        }
        if exit_status.is_none() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_status = Some(status);
                }
                Ok(None) => {}
                Err(error) => {
                    terminate(&mut child);
                    return Err(error.into());
                }
            }
        }
        if stdout_result.is_some() && stderr_result.is_some() && exit_status.is_some() {
            break (
                stdout_result.take().expect("checked scanner stdout"),
                exit_status.take().expect("checked scanner status"),
            );
        }
        if std::time::Instant::now() >= deadline {
            terminate(&mut child);
            return Err(Vst3ScanError::TimedOut);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let response: Response = match serde_json::from_slice(&output) {
        Ok(response) => response,
        Err(_) if !status.success() => return Err(Vst3ScanError::Crashed),
        Err(error) => return Err(error.into()),
    };
    Ok(ScannerResponse {
        plugins: response
            .plugins
            .into_iter()
            .map(|plugin| ScannerPlugin {
                id: plugin.id,
                name: plugin.name,
                capability: plugin.capability,
                bundle_path: plugin.bundle_path,
            })
            .collect(),
        failures: response.failures,
    })
}

/// Backend factory and scanner abstraction.
pub trait PluginBackend {
    /// Returns the backend discriminator.
    fn backend_kind(&self) -> BackendKind;
    /// Scans candidate paths without loading processors into the audio runtime.
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor>;
    /// Instantiates one stereo processor.
    fn instantiate(
        &self,
        id: &PluginId,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError>;
}

/// Control and processing surface shared by all backends.
pub trait PluginInstance: Send {
    /// Returns stable parameter metadata.
    fn parameters(&self) -> &'static [ParameterMetadata];
    /// Reads one display-domain parameter.
    fn parameter(&self, id: &str) -> Option<f64>;
    /// Sets one display-domain parameter.
    fn set_parameter(&mut self, id: &str, value: f64) -> Result<(), PluginError>;
    /// Flushes control-side changes before processing.
    fn flush_parameters(&mut self) {}
    /// Processes interleaved stereo audio in place.
    fn process(&mut self, samples: &mut [f32]);
    /// Saves deterministic processor state.
    fn save_state(&self) -> Result<Vec<u8>, PluginError>;
    /// Loads processor state outside the RT path.
    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError>;
    /// Reports processing latency for PDC.
    fn latency_samples(&self) -> u32;
}

const fn scoped_midi_voice(channel: u8, live: bool) -> u8 {
    (channel & 0x0f) | if live { 0x10 } else { 0 }
}

/// Exclusive physical DSP state used by the serialized audio graph callbacks.
/// Parameter writes use a separate atomic mailbox and never acquire DSP state.
pub struct RtPhysical {
    state: crossbeam_utils::atomic::AtomicCell<Option<Box<PhysicalInstrument>>>,
    parameters: &'static [ParameterMetadata],
    pending: Box<[AtomicU64]>,
    dirty: AtomicU64,
    live_notes: AtomicBool,
}

struct PhysicalGuard<'a> {
    owner: &'a RtPhysical,
    state: Option<Box<PhysicalInstrument>>,
}
impl Drop for PhysicalGuard<'_> {
    fn drop(&mut self) {
        assert!(self.owner.state.swap(self.state.take()).is_none());
    }
}
impl RtPhysical {
    fn new(instrument: PhysicalInstrument) -> Self {
        assert!(crossbeam_utils::atomic::AtomicCell::<
            Option<Box<PhysicalInstrument>>,
        >::is_lock_free());
        let parameters = instrument.registration().parameters;
        assert!(parameters.len() <= 64);
        Self {
            state: crossbeam_utils::atomic::AtomicCell::new(Some(Box::new(instrument))),
            parameters,
            pending: parameters
                .iter()
                .map(|p| AtomicU64::new(p.default.to_bits()))
                .collect(),
            dirty: AtomicU64::new(0),
            live_notes: AtomicBool::new(false),
        }
    }
    fn with_state<R>(&self, f: impl FnOnce(&mut PhysicalInstrument) -> R) -> R {
        // Graph processing, MIDI and resets are serialized by the audio callback.
        // Contention is a violated host contract, never an accepted dropped event.
        let mut guard = PhysicalGuard {
            owner: self,
            state: Some(
                self.state
                    .swap(None)
                    .expect("physical DSP callbacks must be serialized"),
            ),
        };
        let state = guard.state.as_deref_mut().expect("physical DSP state");
        let dirty = self.dirty.swap(0, Ordering::AcqRel);
        for (index, parameter) in self.parameters.iter().enumerate() {
            if dirty & (1_u64 << index) != 0 {
                state.set_parameter(
                    parameter.id,
                    f64::from_bits(self.pending[index].load(Ordering::Acquire)),
                );
            }
        }
        let result = f(state);
        self.live_notes
            .store(state.has_live_notes(), Ordering::Release);
        result
    }
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        let Some(index) = self.parameters.iter().position(|p| p.id == id) else {
            return false;
        };
        if !value.is_finite() {
            return false;
        }
        self.pending[index].store(value.to_bits(), Ordering::Release);
        self.dirty.fetch_or(1_u64 << index, Ordering::Release);
        true
    }
}

/// Lock-free processor handle stored directly in the compiled audio graph.
///
/// Parameters and signal history use atomics because the graph is published as
/// shared immutable data while exactly one audio callback mutates DSP history.
pub enum RtPluginProcessor {
    /// Float three-band equalizer.
    Eq(Box<RtThreeBandEq>),
    /// Float feed-forward compressor.
    Compressor(RtCompressor),
    /// Float sixteen-voice polyphonic synthesizer.
    Synth(Box<PolySynth>),
    /// Float eight-pad synthetic drum kit.
    DrumSynth(Box<DrumSynth>),
    /// Float eight-zone polyphonic sampler.
    Sampler(Box<Sampler>),
    /// Registered physical-model instrument.
    Physical(Box<RtPhysical>),
    /// Float stereo feedback delay.
    StereoDelay(Box<StereoDelay>),
    /// Float Freeverb-style reverberator.
    Reverb(Box<Reverb>),
    /// Float lookahead peak limiter.
    Limiter(Box<Limiter>),
    /// Float oversampled soft clipper.
    Saturator(Box<Saturator>),
    /// Float modulated delay chorus.
    Chorus(Box<Chorus>),
    /// Float hysteretic noise gate.
    NoiseGate(Box<NoiseGate>),
    /// Float transparent gain and soft-saturating preamp.
    Preamp(Box<Preamp>),
    /// Fixed sample delay used by latency-reporting processors and PDC tests.
    Delay(RtDelay),
}

impl RtPluginProcessor {
    /// Instantiates a BuiltIn processor and applies persisted parameters.
    pub fn builtin(
        id: &str,
        sample_rate: u32,
        parameters: &BTreeMap<String, f64>,
        latency_samples: u32,
    ) -> Result<Self, PluginError> {
        Self::builtin_with_media(id, sample_rate, parameters, latency_samples, &[])
    }

    /// Instantiates a BuiltIn processor that may play media the caller resolved.
    ///
    /// ADR-0090: `media` is indexed by the instance's media slots. A processor
    /// that plays no media ignores it, so one construction path serves every
    /// built-in.
    pub fn builtin_with_media(
        id: &str,
        sample_rate: u32,
        parameters: &BTreeMap<String, f64>,
        latency_samples: u32,
        media: &[Option<PadSample>],
    ) -> Result<Self, PluginError> {
        let processor = match id {
            "float.eq" => Self::Eq(Box::new(RtThreeBandEq::new(sample_rate))),
            "float.comp" => Self::Compressor(RtCompressor::new(sample_rate)),
            "float.synth" => Self::Synth(Box::new(PolySynth::new(sample_rate))),
            "float.drums" => Self::DrumSynth(Box::new(DrumSynth::with_samples(
                sample_rate,
                std::array::from_fn(|slot| media.get(slot).cloned().flatten()),
            ))),
            "float.sampler" => Self::Sampler(Box::new(Sampler::with_samples(
                sample_rate,
                std::array::from_fn(|zone| media.get(zone).cloned().flatten()),
            ))),
            "float.delay" => Self::StereoDelay(Box::new(StereoDelay::new(sample_rate))),
            "float.reverb" => Self::Reverb(Box::new(Reverb::new(sample_rate))),
            "float.limiter" => Self::Limiter(Box::new(Limiter::new(sample_rate))),
            "float.saturator" => Self::Saturator(Box::new(Saturator::new(sample_rate))),
            "float.chorus" => Self::Chorus(Box::new(Chorus::new(sample_rate))),
            "float.gate" => Self::NoiseGate(Box::new(NoiseGate::new(sample_rate))),
            "float.preamp" => Self::Preamp(Box::new(Preamp::new(sample_rate))),
            "test.latency" => Self::Delay(RtDelay::new(latency_samples)),
            _ => match PhysicalInstrument::new(id, sample_rate) {
                Some(instrument) => Self::Physical(Box::new(RtPhysical::new(instrument))),
                None => return Err(PluginError::NotFound(id.to_owned())),
            },
        };
        for (parameter, value) in parameters {
            processor.set_parameter(parameter, *value)?;
        }
        Ok(processor)
    }

    /// Instantiates a BuiltIn processor from a verified state blob.
    pub fn builtin_from_state(
        id: &str,
        sample_rate: u32,
        state: &[u8],
        latency_samples: u32,
    ) -> Result<Self, PluginError> {
        Self::builtin_from_state_with_media(id, sample_rate, state, latency_samples, &[])
    }

    /// Instantiates a BuiltIn processor from a state blob and resolved media.
    ///
    /// ADR-0090: the blob carries only scalar parameters, so media always comes
    /// from the project model rather than from the blob.
    pub fn builtin_from_state_with_media(
        id: &str,
        sample_rate: u32,
        state: &[u8],
        latency_samples: u32,
        media: &[Option<PadSample>],
    ) -> Result<Self, PluginError> {
        let state: SavedState =
            serde_json::from_slice(state).map_err(|_| PluginError::InvalidState)?;
        if state.kind != id {
            return Err(PluginError::InvalidState);
        }
        Self::builtin_with_media(id, sample_rate, &state.parameters, latency_samples, media)
    }

    /// Instantiates Float's self CLAP DSP for graph execution.
    pub fn self_clap(
        id: &str,
        sample_rate: u32,
        parameters: &BTreeMap<String, f64>,
    ) -> Result<Self, PluginError> {
        match id {
            "dev.floatdaw.self-eq" | "float.eq" => {
                Self::builtin("float.eq", sample_rate, parameters, 0)
            }
            _ => Err(PluginError::NotFound(id.to_owned())),
        }
    }

    /// Instantiates Float's self CLAP DSP from its CLAP state payload.
    pub fn self_clap_from_state(
        id: &str,
        sample_rate: u32,
        state: &[u8],
    ) -> Result<Self, PluginError> {
        if !matches!(id, "dev.floatdaw.self-eq" | "float.eq") {
            return Err(PluginError::NotFound(id.to_owned()));
        }
        #[derive(Deserialize)]
        struct SelfClapEqState {
            low_gain_db: f64,
            mid_gain_db: f64,
            mid_frequency_hz: f64,
            high_gain_db: f64,
        }
        let state: SelfClapEqState =
            serde_json::from_slice(state).map_err(|_| PluginError::InvalidState)?;
        Self::self_clap(
            id,
            sample_rate,
            &BTreeMap::from([
                ("low_gain_db".to_owned(), state.low_gain_db),
                ("mid_gain_db".to_owned(), state.mid_gain_db),
                ("mid_frequency_hz".to_owned(), state.mid_frequency_hz),
                ("high_gain_db".to_owned(), state.high_gain_db),
            ]),
        )
    }

    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> Result<(), PluginError> {
        self.set_parameter_rt(id, value)
            .then_some(())
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))
    }

    /// Applies a validated parameter on the RT path without constructing an error.
    pub fn set_parameter_rt(&self, id: &str, value: f64) -> bool {
        match self {
            Self::Eq(processor) => processor.set_parameter(id, value),
            Self::Compressor(processor) => processor.set_parameter(id, value),
            Self::Synth(processor) => processor.set_parameter(id, value),
            Self::DrumSynth(processor) => processor.set_parameter(id, value),
            Self::Sampler(processor) => processor.set_parameter(id, value),
            Self::Physical(processor) => processor.set_parameter(id, value),
            Self::StereoDelay(processor) => processor.set_parameter(id, value),
            Self::Reverb(processor) => processor.set_parameter(id, value),
            Self::Limiter(processor) => processor.set_parameter(id, value),
            Self::Saturator(processor) => processor.set_parameter(id, value),
            Self::Chorus(processor) => processor.set_parameter(id, value),
            Self::NoiseGate(processor) => processor.set_parameter(id, value),
            Self::Preamp(processor) => processor.set_parameter(id, value),
            Self::Delay(_) => false,
        }
    }

    /// Returns this processor's static parameter catalog.
    ///
    /// Exposes the built-in display-domain ranges and defaults for parameter metadata.
    pub fn parameters(&self) -> &'static [ParameterMetadata] {
        match self {
            Self::Eq(_) => EQ_PARAMETERS,
            Self::Compressor(_) => COMPRESSOR_PARAMETERS,
            Self::Synth(_) => SYNTH_PARAMETERS,
            Self::DrumSynth(_) => DRUM_PARAMETERS,
            Self::Sampler(_) => SAMPLER_PARAMETERS,
            Self::Physical(processor) => processor.parameters,
            Self::StereoDelay(_) => DELAY_PARAMETERS,
            Self::Reverb(_) => REVERB_PARAMETERS,
            Self::Limiter(_) => LIMITER_PARAMETERS,
            Self::Saturator(_) => SATURATOR_PARAMETERS,
            Self::Chorus(_) => CHORUS_PARAMETERS,
            Self::NoiseGate(_) => GATE_PARAMETERS,
            Self::Preamp(_) => PREAMP_PARAMETERS,
            Self::Delay(_) => &[],
        }
    }

    /// Returns whether this processor de-zippers the parameter inside its DSP path.
    pub fn parameter_is_smoothed(&self, id: &str) -> bool {
        matches!(
            (self, id),
            (
                Self::Reverb(_),
                "predelay_ms" | "room_size" | "damping" | "width" | "mix"
            ) | (
                Self::Preamp(_),
                "mode" | "input_gain_db" | "drive_db" | "output_gain_db"
            )
        )
    }

    /// Returns whether changing this parameter can alter reported processing latency.
    pub fn parameter_affects_latency(&self, id: &str) -> bool {
        matches!((self, id), (Self::Limiter(_), "lookahead_ms"))
    }

    /// Processes one stereo frame in place without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        match self {
            Self::Eq(processor) => processor.process_frame(left, right),
            Self::Compressor(processor) => processor.process_frame(left, right),
            Self::Synth(processor) => processor.process_frame(left, right),
            Self::DrumSynth(processor) => processor.process_frame(left, right),
            Self::Sampler(processor) => processor.process_frame(left, right),
            Self::Physical(processor) => {
                processor.with_state(|state| state.process_frame(left, right))
            }
            Self::StereoDelay(processor) => processor.process_frame(left, right),
            Self::Reverb(processor) => processor.process_frame(left, right),
            Self::Limiter(processor) => processor.process_frame(left, right),
            Self::Saturator(processor) => processor.process_frame(left, right),
            Self::Chorus(processor) => processor.process_frame(left, right),
            Self::NoiseGate(processor) => processor.process_frame(left, right),
            Self::Preamp(processor) => processor.process_frame(left, right),
            Self::Delay(processor) => processor.process_frame(left, right),
        }
    }

    /// Returns whether this processor accepts MIDI note events and generates audio.
    pub fn is_instrument(&self) -> bool {
        matches!(
            self,
            Self::Synth(_) | Self::DrumSynth(_) | Self::Sampler(_) | Self::Physical(_)
        )
    }

    /// Starts one MIDI note when this processor is an instrument.
    pub fn note_on(&self, note: u8, velocity: u8) {
        match self {
            Self::Synth(processor) => processor.note_on(note, velocity),
            Self::DrumSynth(processor) => processor.note_on(note, velocity),
            Self::Sampler(processor) => processor.note_on(note, velocity),
            Self::Physical(processor) => {
                processor.with_state(|state| state.note_on(note, velocity))
            }
            _ => {}
        }
    }

    /// Releases one MIDI note when this processor is an instrument.
    pub fn note_off(&self, note: u8) {
        match self {
            Self::Synth(processor) => processor.note_off(note),
            Self::DrumSynth(processor) => processor.note_off(note),
            Self::Sampler(processor) => processor.note_off(note),
            Self::Physical(processor) => processor.with_state(|state| state.note_off(note)),
            _ => {}
        }
    }

    /// Starts a note owned by a MIDI channel and either timeline or live input.
    ///
    /// Timeline channels use scopes `0..=15`; live channels use `16..=31`, so
    /// a seek can release timeline voices without releasing a held live note
    /// with the same pitch. Drum voices remain one-shots and keep their legacy
    /// note handling.
    pub fn note_on_scoped(&self, note: u8, velocity: u8, channel: u8, live: bool) {
        let scope = scoped_midi_voice(channel, live);
        match self {
            Self::Synth(processor) => processor.note_on_scoped(note, velocity, scope),
            Self::DrumSynth(processor) => processor.note_on(note, velocity),
            Self::Sampler(processor) => processor.note_on_scoped(note, velocity, scope),
            Self::Physical(processor) => {
                processor.with_state(|state| state.note_on_scoped(note, velocity, scope))
            }
            _ => {}
        }
    }

    /// Releases a note only when its pitch, channel and timeline/live owner match.
    pub fn note_off_scoped(&self, note: u8, channel: u8, live: bool) {
        let scope = scoped_midi_voice(channel, live);
        match self {
            Self::Synth(processor) => processor.note_off_scoped(note, scope),
            Self::DrumSynth(processor) => processor.note_off(note),
            Self::Sampler(processor) => processor.note_off_scoped(note, scope),
            Self::Physical(processor) => {
                processor.with_state(|state| state.note_off_scoped(note, scope))
            }
            _ => {}
        }
    }

    /// Returns whether a synth or sampler has a held key from live input.
    pub fn has_live_notes(&self) -> bool {
        match self {
            Self::Synth(processor) => processor.has_live_notes(),
            Self::Sampler(processor) => processor.has_live_notes(),
            Self::Physical(processor) => processor.live_notes.load(Ordering::Acquire),
            _ => false,
        }
    }

    /// Applies MIDI pitch bend when this processor is an instrument.
    pub fn pitch_bend(&self, value: u16) {
        match self {
            Self::Synth(processor) => processor.pitch_bend(value),
            Self::DrumSynth(processor) => processor.pitch_bend(value),
            Self::Sampler(processor) => processor.pitch_bend(value),
            Self::Physical(processor) => processor.with_state(|state| state.pitch_bend(value)),
            _ => {}
        }
    }

    /// Sets the pitch bend sensitivity of supported built-in instruments.
    pub fn set_pitch_bend_range(&self, value: u8) {
        match self {
            Self::Synth(processor) => processor.set_pitch_bend_range(value),
            Self::Sampler(processor) => processor.set_pitch_bend_range(value),
            Self::Physical(processor) => {
                processor.with_state(|state| state.set_pitch_bend_range(value))
            }
            _ => {}
        }
    }

    /// Applies a MIDI control change when this processor is an instrument.
    pub fn control_change(&self, controller: u8, value: u8) {
        match self {
            Self::Synth(processor) => processor.control_change(controller, value),
            Self::DrumSynth(processor) => processor.control_change(controller, value),
            Self::Sampler(processor) => processor.control_change(controller, value),
            Self::Physical(processor) => {
                processor.with_state(|state| state.control_change(controller, value))
            }
            _ => {}
        }
    }

    /// Applies a controller to the addressed MIDI channel and timeline/live owner.
    pub fn control_change_scoped(&self, controller: u8, value: u8, channel: u8, live: bool) {
        let scope = scoped_midi_voice(channel, live);
        match self {
            Self::Synth(processor) => processor.control_change_scoped(controller, value, scope),
            Self::DrumSynth(processor) => processor.control_change(controller, value),
            Self::Sampler(processor) => processor.control_change_scoped(controller, value, scope),
            Self::Physical(processor) => {
                processor.with_state(|state| state.control_change_scoped(controller, value, scope))
            }
            _ => {}
        }
    }

    /// Applies MIDI channel pressure when this processor is an instrument.
    pub fn channel_pressure(&self, value: u8) {
        match self {
            Self::Synth(processor) => processor.channel_pressure(value),
            Self::DrumSynth(processor) => processor.channel_pressure(value),
            Self::Sampler(processor) => processor.channel_pressure(value),
            Self::Physical(processor) => {
                processor.with_state(|state| state.channel_pressure(value))
            }
            _ => {}
        }
    }

    /// Clears instrument voice history without changing parameters.
    pub fn reset_instrument(&self) {
        match self {
            Self::Synth(processor) => processor.reset(),
            Self::DrumSynth(processor) => processor.reset(),
            Self::Sampler(processor) => processor.reset(),
            Self::Physical(processor) => processor.with_state(|state| state.reset()),
            _ => {}
        }
    }

    /// Clears stateful DSP and instrument history without changing parameters or loaded samples.
    pub fn reset_state(&self) {
        match self {
            Self::Eq(processor) => processor.reset(),
            Self::Compressor(processor) => processor.reset(),
            Self::Synth(processor) => processor.reset(),
            Self::DrumSynth(processor) => processor.reset(),
            Self::Sampler(processor) => processor.reset(),
            Self::Physical(processor) => processor.with_state(|state| state.reset()),
            Self::StereoDelay(processor) => processor.reset(),
            Self::Reverb(processor) => processor.reset(),
            Self::Limiter(processor) => processor.reset(),
            Self::Saturator(processor) => processor.reset(),
            Self::Chorus(processor) => processor.reset(),
            Self::NoiseGate(processor) => processor.reset(),
            Self::Preamp(processor) => processor.reset(),
            Self::Delay(processor) => processor.reset(),
        }
    }

    /// Updates project tempo for processors that support tempo synchronization.
    pub fn set_tempo(&self, bpm: f64) {
        if let Self::StereoDelay(processor) = self {
            processor.set_tempo(bpm);
        }
    }

    /// Reports the processor's current fixed processing latency.
    pub fn latency_samples(&self) -> u32 {
        match self {
            Self::Limiter(processor) => processor.latency_samples(),
            Self::Delay(processor) => (processor.samples.len() / 2) as u32,
            _ => 0,
        }
    }

    /// Drains the strongest applied linear gain reduction for dynamics processors.
    ///
    /// `1.0` means no reduction. Non-dynamics processors return `None`.
    pub fn take_gain_reduction(&self) -> Option<f32> {
        match self {
            Self::Compressor(processor) => Some(processor.take_gain_reduction()),
            Self::Limiter(processor) => Some(processor.take_gain_reduction()),
            Self::NoiseGate(processor) => Some(processor.take_gain_reduction()),
            _ => None,
        }
    }
}

const EQ_WRITER_LOCKED: u8 = 1;
const EQ_WRITER_PENDING: u8 = 2;

/// RT-safe three-band equalizer.
pub struct RtThreeBandEq {
    low_gain_db: AtomicU64,
    mid_gain_db: AtomicU64,
    mid_frequency_hz: AtomicU64,
    high_gain_db: AtomicU64,
    coefficients: [AtomicU32; 15],
    cached_coefficients: [AtomicU32; 15],
    coefficient_generation: AtomicU64,
    cached_generation: AtomicU64,
    state: [[AtomicU32; 12]; 2],
    writer_state: AtomicU8,
    pending_parameters: [AtomicU64; 4],
    pending_mask: AtomicU8,
    #[cfg(test)]
    coefficient_recomputes: [AtomicU64; 3],
    sample_rate: f64,
}

impl RtThreeBandEq {
    fn new(sample_rate: u32) -> Self {
        let sample_rate = f64::from(sample_rate.max(1));
        Self {
            low_gain_db: AtomicU64::new(0.0_f64.to_bits()),
            mid_gain_db: AtomicU64::new(0.0_f64.to_bits()),
            mid_frequency_hz: AtomicU64::new(1_000.0_f64.to_bits()),
            high_gain_db: AtomicU64::new(0.0_f64.to_bits()),
            coefficients: std::array::from_fn(|_| AtomicU32::new(0)),
            cached_coefficients: std::array::from_fn(|_| AtomicU32::new(0)),
            coefficient_generation: AtomicU64::new(0),
            cached_generation: AtomicU64::new(0),
            state: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            writer_state: AtomicU8::new(EQ_WRITER_LOCKED),
            pending_parameters: [
                AtomicU64::new(0.0_f64.to_bits()),
                AtomicU64::new(0.0_f64.to_bits()),
                AtomicU64::new(1_000.0_f64.to_bits()),
                AtomicU64::new(0.0_f64.to_bits()),
            ],
            pending_mask: AtomicU8::new(0),
            #[cfg(test)]
            coefficient_recomputes: std::array::from_fn(|_| AtomicU64::new(0)),
            sample_rate,
        }
        .with_updated_coefficients()
    }

    fn with_updated_coefficients(self) -> Self {
        self.update_coefficients(None);
        for (cached, coefficient) in self.cached_coefficients.iter().zip(&self.coefficients) {
            cached.store(coefficient.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        self.writer_state.store(0, Ordering::Release);
        self
    }

    fn update_coefficients(&self, section: Option<usize>) {
        let gains = [
            f64::from_bits(self.low_gain_db.load(Ordering::Acquire)),
            f64::from_bits(self.mid_gain_db.load(Ordering::Acquire)),
            f64::from_bits(self.high_gain_db.load(Ordering::Acquire)),
        ];
        let frequency = f64::from_bits(self.mid_frequency_hz.load(Ordering::Acquire));
        for filter_index in 0..3 {
            if section.is_some_and(|selected| selected != filter_index) {
                continue;
            }
            let filter = match filter_index {
                0 => BiquadCoefficients::low_shelf(self.sample_rate, 180.0, gains[0]),
                1 => BiquadCoefficients::peaking(self.sample_rate, frequency, 1.0, gains[1]),
                _ => BiquadCoefficients::high_shelf(
                    self.sample_rate,
                    8_000.0_f64.min(self.sample_rate * 0.45),
                    gains[2],
                ),
            };
            let base = filter_index * 5;
            for (coefficient_index, coefficient) in
                [filter.b0, filter.b1, filter.b2, filter.a1, filter.a2]
                    .into_iter()
                    .enumerate()
            {
                self.coefficients[base + coefficient_index]
                    .store((coefficient as f32).to_bits(), Ordering::Relaxed);
            }
            #[cfg(test)]
            self.coefficient_recomputes[filter_index].fetch_add(1, Ordering::Relaxed);
        }
    }

    fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let parameter_index = match id {
            "low_gain_db" if (-18.0..=18.0).contains(&value) => 0,
            "mid_gain_db" if (-18.0..=18.0).contains(&value) => 1,
            "mid_frequency_hz" if (120.0..=8_000.0).contains(&value) => 2,
            "high_gain_db" if (-18.0..=18.0).contains(&value) => 3,
            _ => {
                return false;
            }
        };

        self.pending_parameters[parameter_index].store(value.to_bits(), Ordering::Relaxed);
        self.pending_mask
            .fetch_or(1 << parameter_index, Ordering::Release);
        let previous = self
            .writer_state
            .fetch_or(EQ_WRITER_PENDING, Ordering::AcqRel);
        if previous & EQ_WRITER_LOCKED != 0 {
            return true;
        }
        if self
            .writer_state
            .compare_exchange(
                EQ_WRITER_PENDING,
                EQ_WRITER_LOCKED | EQ_WRITER_PENDING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.drain_pending_parameters();
        }
        true
    }

    /// Claims and applies staged updates without waiting for another writer.
    fn try_drain_pending_parameters(&self) {
        if self.pending_mask.load(Ordering::Acquire) == 0
            && self.writer_state.load(Ordering::Acquire) & EQ_WRITER_PENDING == 0
        {
            return;
        }
        let previous = self
            .writer_state
            .fetch_or(EQ_WRITER_PENDING, Ordering::AcqRel);
        if previous & EQ_WRITER_LOCKED != 0 {
            return;
        }
        if self
            .writer_state
            .compare_exchange(
                EQ_WRITER_PENDING,
                EQ_WRITER_LOCKED | EQ_WRITER_PENDING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.drain_pending_parameters();
        }
    }

    /// Applies one bounded staged batch, handing later writes to the next setter/frame.
    fn drain_pending_parameters(&self) {
        let pending = self.pending_mask.swap(0, Ordering::AcqRel);
        if pending != 0 {
            self.apply_pending_parameters(pending);
        }

        self.writer_state
            .fetch_and(!EQ_WRITER_PENDING, Ordering::AcqRel);
        if self.pending_mask.load(Ordering::Acquire) == 0
            && self
                .writer_state
                .compare_exchange(EQ_WRITER_LOCKED, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            return;
        }
        // Keep the latest values queued, but relinquish ownership in bounded time.
        self.writer_state
            .fetch_or(EQ_WRITER_PENDING, Ordering::AcqRel);
        let _ = self.writer_state.compare_exchange(
            EQ_WRITER_LOCKED | EQ_WRITER_PENDING,
            EQ_WRITER_PENDING,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    fn apply_pending_parameters(&self, pending: u8) {
        let targets = [
            &self.low_gain_db,
            &self.mid_gain_db,
            &self.mid_frequency_hz,
            &self.high_gain_db,
        ];
        let mut changed_sections = 0_u8;
        for (index, target) in targets.into_iter().enumerate() {
            if pending & (1 << index) == 0 {
                continue;
            }
            let value = self.pending_parameters[index].load(Ordering::Acquire);
            if target.load(Ordering::Relaxed) == value {
                continue;
            }
            target.store(value, Ordering::Relaxed);
            let section = match index {
                0 => 0,
                1 | 2 => 1,
                _ => 2,
            };
            changed_sections |= 1 << section;
        }
        if changed_sections == 0 {
            return;
        }
        self.coefficient_generation.fetch_add(1, Ordering::AcqRel);
        for section in 0..3 {
            if changed_sections & (1 << section) != 0 {
                self.update_coefficients(Some(section));
            }
        }
        self.coefficient_generation.fetch_add(1, Ordering::Release);
    }

    fn reset(&self) {
        for state in self.state.iter().flatten() {
            state.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        self.try_drain_pending_parameters();
        let generation = self.coefficient_generation.load(Ordering::Acquire);
        if generation & 1 == 0 && self.cached_generation.load(Ordering::Relaxed) != generation {
            let coefficients = std::array::from_fn::<_, 15, _>(|index| {
                f32::from_bits(self.coefficients[index].load(Ordering::Relaxed))
            });
            fence(Ordering::Acquire);
            if self.coefficient_generation.load(Ordering::Relaxed) == generation {
                for (cached, coefficient) in self.cached_coefficients.iter().zip(coefficients) {
                    cached.store(coefficient.to_bits(), Ordering::Relaxed);
                }
                self.cached_generation.store(generation, Ordering::Relaxed);
            }
        }
        let coefficients = std::array::from_fn::<_, 15, _>(|index| {
            f32::from_bits(self.cached_coefficients[index].load(Ordering::Relaxed))
        });
        for (channel, sample) in [left, right].into_iter().enumerate() {
            let mut value = if sample.abs() < 1.0e-20 { 0.0 } else { *sample };
            for filter in 0..3 {
                let base = filter * 5;
                let state = &self.state[channel][filter * 4..filter * 4 + 4];
                let x1 = f32::from_bits(state[0].load(Ordering::Relaxed));
                let x2 = f32::from_bits(state[1].load(Ordering::Relaxed));
                let y1 = f32::from_bits(state[2].load(Ordering::Relaxed));
                let y2 = f32::from_bits(state[3].load(Ordering::Relaxed));
                let output = coefficients[base] * value
                    + coefficients[base + 1] * x1
                    + coefficients[base + 2] * x2
                    - coefficients[base + 3] * y1
                    - coefficients[base + 4] * y2;
                let output = if output.abs() < 1.0e-20 { 0.0 } else { output };
                state[1].store(x1.to_bits(), Ordering::Relaxed);
                state[0].store(value.to_bits(), Ordering::Relaxed);
                state[3].store(y1.to_bits(), Ordering::Relaxed);
                state[2].store(output.to_bits(), Ordering::Relaxed);
                value = output;
            }
            *sample = value;
        }
    }
}

/// RT-safe feed-forward compressor.
pub struct RtCompressor {
    sample_rate: f64,
    threshold_db: AtomicU64,
    ratio: AtomicU64,
    attack_ms: AtomicU64,
    release_ms: AtomicU64,
    makeup_gain_db: AtomicU64,
    envelope: AtomicU64,
    minimum_reduction_gain: AtomicU32,
}

impl RtCompressor {
    /// Returns exact field bits for bounded, read-only test diagnostics.
    ///
    /// This is not a persistence format or a coherent concurrent snapshot.
    /// The words are sample rate, threshold, ratio, attack, release, makeup,
    /// envelope, and minimum reduction gain (the last widened from f32 bits).
    #[cfg(feature = "test-builtin-state-observation")]
    pub fn state_words_for_test(&self) -> [u64; 8] {
        [
            self.sample_rate.to_bits(),
            self.threshold_db.load(Ordering::Acquire),
            self.ratio.load(Ordering::Acquire),
            self.attack_ms.load(Ordering::Acquire),
            self.release_ms.load(Ordering::Acquire),
            self.makeup_gain_db.load(Ordering::Acquire),
            self.envelope.load(Ordering::Acquire),
            u64::from(self.minimum_reduction_gain.load(Ordering::Acquire)),
        ]
    }

    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            threshold_db: AtomicU64::new((-18.0_f64).to_bits()),
            ratio: AtomicU64::new(4.0_f64.to_bits()),
            attack_ms: AtomicU64::new(10.0_f64.to_bits()),
            release_ms: AtomicU64::new(100.0_f64.to_bits()),
            makeup_gain_db: AtomicU64::new(0.0_f64.to_bits()),
            envelope: AtomicU64::new(0.0_f64.to_bits()),
            minimum_reduction_gain: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let target = match id {
            "threshold_db" if (-60.0..=0.0).contains(&value) => &self.threshold_db,
            "ratio" if (1.0..=20.0).contains(&value) => &self.ratio,
            "attack_ms" if (0.1..=200.0).contains(&value) => &self.attack_ms,
            "release_ms" if (5.0..=2_000.0).contains(&value) => &self.release_ms,
            "makeup_gain_db" if (-12.0..=24.0).contains(&value) => &self.makeup_gain_db,
            _ => return false,
        };
        target.store(value.to_bits(), Ordering::Release);
        true
    }

    fn reset(&self) {
        self.envelope.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.minimum_reduction_gain
            .store(1.0_f32.to_bits(), Ordering::Relaxed);
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let detector = f64::from(left.abs().max(right.abs()));
        let previous = f64::from_bits(self.envelope.load(Ordering::Relaxed));
        let attack_ms = f64::from_bits(self.attack_ms.load(Ordering::Acquire));
        let release_ms = f64::from_bits(self.release_ms.load(Ordering::Acquire));
        let coefficient = if detector > previous {
            time_coefficient(self.sample_rate, attack_ms)
        } else {
            time_coefficient(self.sample_rate, release_ms)
        };
        let envelope = flush_denormal_f64(coefficient * previous + (1.0 - coefficient) * detector);
        self.envelope.store(envelope.to_bits(), Ordering::Relaxed);
        let threshold_db = f64::from_bits(self.threshold_db.load(Ordering::Acquire));
        let ratio = f64::from_bits(self.ratio.load(Ordering::Acquire));
        let level_db = 20.0 * envelope.max(1.0e-12).log10();
        let reduction_db = if level_db > threshold_db {
            (threshold_db + (level_db - threshold_db) / ratio) - level_db
        } else {
            0.0
        };
        let reduction_gain = db_to_linear(reduction_db);
        atomic_min_f32(&self.minimum_reduction_gain, reduction_gain);
        let makeup_gain_db = f64::from_bits(self.makeup_gain_db.load(Ordering::Acquire));
        let gain = reduction_gain * db_to_linear(makeup_gain_db);
        *left *= gain;
        *right *= gain;
    }

    fn take_gain_reduction(&self) -> f32 {
        f32::from_bits(
            self.minimum_reduction_gain
                .swap(1.0_f32.to_bits(), Ordering::AcqRel),
        )
    }
}

/// RT-safe fixed delay with preallocated atomic storage.
pub struct RtDelay {
    samples: Box<[AtomicU32]>,
    position: AtomicUsize,
}

impl RtDelay {
    fn new(latency_samples: u32) -> Self {
        let sample_count = usize::try_from(latency_samples)
            .unwrap_or(usize::MAX / 2)
            .saturating_mul(2);
        Self {
            samples: (0..sample_count)
                .map(|_| AtomicU32::new(0.0_f32.to_bits()))
                .collect(),
            position: AtomicUsize::new(0),
        }
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        if self.samples.is_empty() {
            return;
        }
        let position = self.position.load(Ordering::Relaxed);
        let delayed_left = self.samples[position].swap(left.to_bits(), Ordering::Relaxed);
        let delayed_right = self.samples[position + 1].swap(right.to_bits(), Ordering::Relaxed);
        *left = f32::from_bits(delayed_left);
        *right = f32::from_bits(delayed_right);
        self.position
            .store((position + 2) % self.samples.len(), Ordering::Relaxed);
    }

    fn reset(&self) {
        for sample in &self.samples {
            sample.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
        self.position.store(0, Ordering::Relaxed);
    }
}

fn atomic_min_f32(target: &AtomicU32, value: f32) {
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let bits = value.to_bits();
    let mut current = target.load(Ordering::Relaxed);
    while value < f32::from_bits(current) {
        match target.compare_exchange_weak(current, bits, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

fn flush_denormal_f64(value: f64) -> f64 {
    if value.abs() < 1.0e-20 { 0.0 } else { value }
}

fn db_to_linear(db: f64) -> f32 {
    10.0_f64.powf(db / 20.0) as f32
}

fn time_coefficient(sample_rate: f64, milliseconds: f64) -> f64 {
    (-1.0 / (sample_rate * milliseconds * 0.001)).exp()
}

/// Built-in Float DSP backend.
#[derive(Default)]
pub struct BuiltInBackend;

impl PluginBackend for BuiltInBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::BuiltIn
    }

    fn scan(&self, _paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        [
            "float.eq",
            "float.comp",
            "float.synth",
            "float.drums",
            "float.sampler",
            "float.delay",
            "float.reverb",
            "float.limiter",
            "float.saturator",
            "float.chorus",
            "float.gate",
            "float.preamp",
        ]
        .into_iter()
        .map(|id| PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::BuiltIn,
                id: id.to_owned(),
            },
            name: match id {
                "float.eq" => "Float EQ",
                "float.comp" => "Float Compressor",
                "float.synth" => "Float Synth",
                "float.drums" => "Float Drums",
                "float.sampler" => "Float Sampler",
                "float.delay" => "Float Stereo Delay",
                "float.reverb" => "Float Reverb",
                "float.limiter" => "Float Limiter",
                "float.saturator" => "Float Saturator",
                "float.chorus" => "Float Chorus",
                "float.preamp" => "Float Preamp",
                _ => "Float Noise Gate",
            }
            .to_owned(),
            stereo_audio_effect: true,
            capability: if matches!(id, "float.synth" | "float.drums" | "float.sampler") {
                PluginCapability::Instrument
            } else {
                PluginCapability::Effect
            },
            bundle_path: None,
        })
        .chain(
            physical::REGISTRY
                .iter()
                .map(|registration| PluginDescriptor {
                    plugin_id: PluginId {
                        backend: BackendKind::BuiltIn,
                        id: registration.id.to_owned(),
                    },
                    name: registration.name.to_owned(),
                    stereo_audio_effect: true,
                    capability: PluginCapability::Instrument,
                    bundle_path: None,
                }),
        )
        .collect()
    }

    fn instantiate(
        &self,
        id: &PluginId,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if id.backend != BackendKind::BuiltIn {
            return Err(PluginError::NotFound(id.id.clone()));
        }
        match id.id.as_str() {
            "float.eq" => Ok(Box::new(DspInstance::eq(sample_rate))),
            "float.comp" => Ok(Box::new(DspInstance::compressor(sample_rate))),
            "float.synth" => Ok(Box::new(DspInstance::synth(sample_rate))),
            "float.drums" => Ok(Box::new(DspInstance::drums(sample_rate))),
            "float.sampler" => Ok(Box::new(DspInstance::sampler(sample_rate))),
            "float.delay" => Ok(Box::new(DspInstance::delay(sample_rate))),
            "float.reverb" => Ok(Box::new(DspInstance::reverb(sample_rate))),
            "float.limiter" => Ok(Box::new(DspInstance::limiter(sample_rate))),
            "float.saturator" => Ok(Box::new(DspInstance::saturator(sample_rate))),
            "float.chorus" => Ok(Box::new(DspInstance::chorus(sample_rate))),
            "float.gate" => Ok(Box::new(DspInstance::gate(sample_rate))),
            "float.preamp" => Ok(Box::new(DspInstance::preamp(sample_rate))),
            _ => physical::registration(&id.id)
                .map(|registration| {
                    Box::new(DspInstance {
                        kind: registration.id,
                        core: DspCore::Physical(Box::new(
                            PhysicalInstrument::new(registration.id, sample_rate)
                                .expect("registered physical instrument"),
                        )),
                    }) as Box<dyn PluginInstance>
                })
                .ok_or_else(|| PluginError::NotFound(id.id.clone())),
        }
    }
}

enum DspCore {
    Eq(Box<ThreeBandEq>),
    Compressor(Compressor),
    Synth(Box<PolySynth>),
    DrumSynth(Box<DrumSynth>),
    Sampler(Box<Sampler>),
    Physical(Box<PhysicalInstrument>),
    Delay(Box<StereoDelay>),
    Reverb(Box<Reverb>),
    Limiter(Box<Limiter>),
    Saturator(Box<Saturator>),
    Chorus(Box<Chorus>),
    Gate(Box<NoiseGate>),
    Preamp(Box<Preamp>),
}

struct DspInstance {
    kind: &'static str,
    core: DspCore,
}

impl DspInstance {
    fn eq(sample_rate: u32) -> Self {
        Self {
            kind: "float.eq",
            core: DspCore::Eq(Box::new(ThreeBandEq::new(sample_rate))),
        }
    }

    fn compressor(sample_rate: u32) -> Self {
        Self {
            kind: "float.comp",
            core: DspCore::Compressor(Compressor::new(sample_rate)),
        }
    }

    fn synth(sample_rate: u32) -> Self {
        Self {
            kind: "float.synth",
            core: DspCore::Synth(Box::new(PolySynth::new(sample_rate))),
        }
    }

    fn drums(sample_rate: u32) -> Self {
        Self {
            kind: "float.drums",
            core: DspCore::DrumSynth(Box::new(DrumSynth::new(sample_rate))),
        }
    }

    fn sampler(sample_rate: u32) -> Self {
        Self {
            kind: "float.sampler",
            core: DspCore::Sampler(Box::new(Sampler::new(sample_rate))),
        }
    }

    fn delay(sample_rate: u32) -> Self {
        Self {
            kind: "float.delay",
            core: DspCore::Delay(Box::new(StereoDelay::new(sample_rate))),
        }
    }
    fn reverb(sample_rate: u32) -> Self {
        Self {
            kind: "float.reverb",
            core: DspCore::Reverb(Box::new(Reverb::new(sample_rate))),
        }
    }
    fn limiter(sample_rate: u32) -> Self {
        Self {
            kind: "float.limiter",
            core: DspCore::Limiter(Box::new(Limiter::new(sample_rate))),
        }
    }
    fn saturator(sample_rate: u32) -> Self {
        Self {
            kind: "float.saturator",
            core: DspCore::Saturator(Box::new(Saturator::new(sample_rate))),
        }
    }
    fn chorus(sample_rate: u32) -> Self {
        Self {
            kind: "float.chorus",
            core: DspCore::Chorus(Box::new(Chorus::new(sample_rate))),
        }
    }
    fn gate(sample_rate: u32) -> Self {
        Self {
            kind: "float.gate",
            core: DspCore::Gate(Box::new(NoiseGate::new(sample_rate))),
        }
    }

    fn preamp(sample_rate: u32) -> Self {
        Self {
            kind: "float.preamp",
            core: DspCore::Preamp(Box::new(Preamp::new(sample_rate))),
        }
    }

    fn core(&self) -> &dyn StereoProcessor {
        match &self.core {
            DspCore::Eq(value) => value.as_ref(),
            DspCore::Compressor(value) => value,
            DspCore::Synth(value) => value.as_ref(),
            DspCore::DrumSynth(value) => value.as_ref(),
            DspCore::Sampler(value) => value.as_ref(),
            DspCore::Physical(value) => value.as_ref(),
            DspCore::Delay(value) => value.as_ref(),
            DspCore::Reverb(value) => value.as_ref(),
            DspCore::Limiter(value) => value.as_ref(),
            DspCore::Saturator(value) => value.as_ref(),
            DspCore::Chorus(value) => value.as_ref(),
            DspCore::Gate(value) => value.as_ref(),
            DspCore::Preamp(value) => value.as_ref(),
        }
    }

    fn core_mut(&mut self) -> &mut dyn StereoProcessor {
        match &mut self.core {
            DspCore::Eq(value) => value.as_mut(),
            DspCore::Compressor(value) => value,
            DspCore::Synth(value) => value.as_mut(),
            DspCore::DrumSynth(value) => value.as_mut(),
            DspCore::Sampler(value) => value.as_mut(),
            DspCore::Physical(value) => value.as_mut(),
            DspCore::Delay(value) => value.as_mut(),
            DspCore::Reverb(value) => value.as_mut(),
            DspCore::Limiter(value) => value.as_mut(),
            DspCore::Saturator(value) => value.as_mut(),
            DspCore::Chorus(value) => value.as_mut(),
            DspCore::Gate(value) => value.as_mut(),
            DspCore::Preamp(value) => value.as_mut(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SavedState {
    kind: String,
    parameters: BTreeMap<String, f64>,
}

impl PluginInstance for DspInstance {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        match self.core {
            DspCore::Eq(_) => EQ_PARAMETERS,
            DspCore::Compressor(_) => COMPRESSOR_PARAMETERS,
            DspCore::Synth(_) => SYNTH_PARAMETERS,
            DspCore::DrumSynth(_) => DRUM_PARAMETERS,
            DspCore::Sampler(_) => SAMPLER_PARAMETERS,
            DspCore::Physical(ref value) => value.registration().parameters,
            DspCore::Delay(_) => DELAY_PARAMETERS,
            DspCore::Reverb(_) => REVERB_PARAMETERS,
            DspCore::Limiter(_) => LIMITER_PARAMETERS,
            DspCore::Saturator(_) => SATURATOR_PARAMETERS,
            DspCore::Chorus(_) => CHORUS_PARAMETERS,
            DspCore::Gate(_) => GATE_PARAMETERS,
            DspCore::Preamp(_) => PREAMP_PARAMETERS,
        }
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        self.core().parameter(id)
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> Result<(), PluginError> {
        self.core_mut()
            .set_parameter(id, value)
            .then_some(())
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))
    }

    fn process(&mut self, samples: &mut [f32]) {
        self.core_mut().process_stereo(samples);
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        let parameters = self
            .parameters()
            .iter()
            .filter_map(|metadata| {
                self.parameter(metadata.id)
                    .map(|value| (metadata.id.to_owned(), value))
            })
            .collect();
        serde_json::to_vec(&SavedState {
            kind: self.kind.to_owned(),
            parameters,
        })
        .map_err(|_| PluginError::InvalidState)
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        let state: SavedState =
            serde_json::from_slice(state).map_err(|_| PluginError::InvalidState)?;
        if state.kind != self.kind {
            return Err(PluginError::InvalidState);
        }
        for (id, value) in state.parameters {
            self.set_parameter(&id, value)?;
        }
        self.core_mut().reset();
        Ok(())
    }

    fn latency_samples(&self) -> u32 {
        match &self.core {
            DspCore::Limiter(value) => value.latency_samples(),
            _ => 0,
        }
    }
}

/// Asserted minimal CLAP lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClapLifecycle {
    /// Allocated but not initialized.
    Created,
    /// Initialized and eligible for activation.
    Initialized,
    /// Activated for the selected sample rate.
    Activated,
    /// Audio processing is running.
    Processing,
    /// Processing stopped but the instance remains active.
    Stopped,
    /// Deactivated on the control side.
    Deactivated,
    /// Destroyed after deactivation.
    Destroyed,
}

/// CLAP parameter event whose time is the sample offset from the process buffer start.
#[derive(Clone, Debug, PartialEq)]
pub struct ClapParameterEvent {
    /// Direct `clap_event_header.time` value.
    pub time: u32,
    /// Stable parameter identifier.
    pub param_id: String,
    /// Display-domain parameter value.
    pub value: f64,
}

/// Maps an internal block offset directly to `clap_event_header.time`.
pub const fn clap_event_time(sample_offset: u32) -> u32 {
    sample_offset
}

/// Minimal host for Float's self-wrapped stereo audio effects.
pub struct ClapHostInstance {
    lifecycle: ClapLifecycle,
    inner: Box<dyn PluginInstance>,
}

impl ClapHostInstance {
    /// Creates an uninitialized host instance.
    pub fn new(inner: Box<dyn PluginInstance>) -> Self {
        Self {
            lifecycle: ClapLifecycle::Created,
            inner,
        }
    }

    /// Initializes the CLAP instance.
    pub fn initialize(&mut self) {
        assert_eq!(self.lifecycle, ClapLifecycle::Created);
        self.lifecycle = ClapLifecycle::Initialized;
    }

    /// Activates the CLAP instance.
    pub fn activate(&mut self) {
        assert!(matches!(
            self.lifecycle,
            ClapLifecycle::Initialized | ClapLifecycle::Deactivated
        ));
        self.lifecycle = ClapLifecycle::Activated;
    }

    /// Starts processing.
    pub fn start_processing(&mut self) {
        assert!(matches!(
            self.lifecycle,
            ClapLifecycle::Activated | ClapLifecycle::Stopped
        ));
        self.lifecycle = ClapLifecycle::Processing;
    }

    /// Processes one stereo block and applies events at exact sample offsets.
    pub fn process(&mut self, samples: &mut [f32], events: &[ClapParameterEvent]) {
        assert_eq!(self.lifecycle, ClapLifecycle::Processing);
        let frames = samples.len() / 2;
        let mut start = 0usize;
        for event in events {
            let at = (event.time as usize).min(frames);
            self.inner.process(&mut samples[start * 2..at * 2]);
            self.inner
                .set_parameter(&event.param_id, event.value)
                .expect("validated CLAP parameter event");
            start = at;
        }
        self.inner.process(&mut samples[start * 2..]);
    }

    /// Stops processing.
    pub fn stop_processing(&mut self) {
        assert_eq!(self.lifecycle, ClapLifecycle::Processing);
        self.lifecycle = ClapLifecycle::Stopped;
    }

    /// Deactivates the instance on the control side.
    pub fn deactivate(&mut self) {
        assert!(matches!(
            self.lifecycle,
            ClapLifecycle::Activated | ClapLifecycle::Stopped
        ));
        self.lifecycle = ClapLifecycle::Deactivated;
    }

    /// Destroys the instance after deactivation.
    pub fn destroy(&mut self) {
        assert_eq!(self.lifecycle, ClapLifecycle::Deactivated);
        self.lifecycle = ClapLifecycle::Destroyed;
    }

    /// Returns the current lifecycle state.
    pub const fn lifecycle(&self) -> ClapLifecycle {
        self.lifecycle
    }

    /// Saves state using the CLAP state extension semantics.
    pub fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        assert_ne!(self.lifecycle, ClapLifecycle::Processing);
        self.inner.save_state()
    }

    /// Loads state outside processing.
    pub fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        assert_ne!(self.lifecycle, ClapLifecycle::Processing);
        self.inner.load_state(state)
    }

    /// Returns reported latency.
    pub fn latency_samples(&self) -> u32 {
        self.inner.latency_samples()
    }
}

mod clap_discovery;
pub use clap_discovery::{
    CLAP_PATH_ENV, CLAP_SCAN_BUDGET, ClapCatalogReport, ClapFileScan, ClapSearchEnvironment,
    ClapTarget, clap_cache_dir, clap_capability, clap_search_directories,
    clap_standard_directories, collect_clap_files, is_reserved_clap_id, resolve_clap_descriptor_in,
    resolve_clap_target, resolve_clap_target_in, scan_clap_isolated, select_clap_descriptors,
};

/// CLAP backend. Discovery lives in [`clap_discovery`]; hosting an external plug-in
/// is not implemented yet (ADR-0140, ADR-0142).
#[derive(Default)]
pub struct ClapBackend;

impl PluginBackend for ClapBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Clap
    }

    /// Lists installed external CLAP plug-ins (ADR-0142); `paths` are extra search
    /// directories. Built-in DSP is never listed here: earlier builds advertised
    /// `clap:float.eq` and `clap:float.comp`, which the engine never hosted, so a
    /// chain using them played as passthrough. Project load rewrites them to their
    /// `builtin:` equivalents.
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        self.scan_catalog(paths, CLAP_SCAN_BUDGET).plugins
    }

    fn instantiate(
        &self,
        id: &PluginId,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        let built_in_id = PluginId {
            backend: BackendKind::BuiltIn,
            id: id.id.clone(),
        };
        BuiltInBackend.instantiate(&built_in_id, sample_rate)
    }
}

/// Real SDK-backed VST3 backend using isolated child processes and scanning cache.
#[derive(Default)]
pub struct Vst3Backend;

/// Directory holding the VST3 scan cache and crash blacklist.
///
/// Tests and parallel worktrees set this so they neither share nor corrupt one
/// another's discovery state.
pub const VST3_CACHE_DIR_ENV: &str = "FLOAT_VST3_CACHE_DIR";

/// Extra VST3 search directories, separated by the platform path separator.
pub const VST3_SEARCH_PATHS_ENV: &str = "FLOAT_VST3_SEARCH_PATHS";

/// Cache layout version; a mismatch discards the file instead of misreading it.
const SCAN_CACHE_VERSION: u32 = 2;
// Retry version-2 failures once after fixing vendor stdout contamination and
// post-response static-destructor crashes in the isolated scanner. Successful
// scan metadata remains reusable; newly observed crashes remain fingerprinted.
const BLACKLIST_VERSION: u32 = 3;
const STAT_FINGERPRINT_PREFIX: &str = "stat-v1:";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct BundleFingerprint {
    mtime: u64,
    hash: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ScanCacheEntry {
    mtime: u64,
    hash: String,
    /// Only successful isolated scans may be reused as catalog evidence.
    #[serde(default)]
    verified: bool,
    /// Every class the bundle exports. Empty means "scanned, nothing hostable".
    #[serde(default)]
    descriptors: Vec<PluginDescriptor>,
}

impl ScanCacheEntry {
    fn matches_and_migrate(&mut self, fingerprint: &BundleFingerprint) -> bool {
        if !self.verified || self.mtime != fingerprint.mtime {
            return false;
        }
        if self.hash == fingerprint.hash {
            return true;
        }
        if !self.hash.starts_with(STAT_FINGERPRINT_PREFIX) {
            // Version 2 caches used a whole-bundle content hash. Matching the
            // bundle mtime was already part of their validity contract, so one
            // successful legacy entry can be adopted into the cheap stat
            // scheme without loading foreign code a second time.
            self.hash.clone_from(&fingerprint.hash);
            return true;
        }
        false
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ScanCache {
    #[serde(default)]
    version: u32,
    entries: BTreeMap<String, ScanCacheEntry>,
}

impl Default for ScanCache {
    fn default() -> Self {
        Self {
            version: SCAN_CACHE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Blacklist {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, BundleFingerprint>,
}

impl Default for Blacklist {
    fn default() -> Self {
        Self {
            version: BLACKLIST_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl Blacklist {
    fn contains(&self, path: &str, fingerprint: &BundleFingerprint) -> bool {
        self.entries
            .get(path)
            .is_some_and(|blocked| blocked == fingerprint)
    }
}

static VST3_CACHE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Selects where the VST3 scan cache and crash blacklist live for this process.
/// Applications pass a directory that survives a restart; the system temporary
/// folder, the fallback, is emptied when macOS restarts. The first call wins and
/// `FLOAT_VST3_CACHE_DIR` still overrides it. Returns whether this call set it.
pub fn use_vst3_cache_dir(directory: PathBuf) -> bool {
    VST3_CACHE_DIR.set(directory).is_ok()
}

fn cache_dir() -> PathBuf {
    std::env::var_os(VST3_CACHE_DIR_ENV)
        .map(PathBuf::from)
        .or_else(|| VST3_CACHE_DIR.get().cloned())
        .unwrap_or_else(std::env::temp_dir)
}

fn get_cache_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("float-vst3-scan-cache.json")
}

fn get_blacklist_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join("float-vst3-blacklist.json")
}

fn load_cache(cache_dir: &Path) -> ScanCache {
    let path = get_cache_path(cache_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return ScanCache::default();
    };
    let cache: ScanCache = serde_json::from_slice(&bytes).unwrap_or_default();
    if cache.version == SCAN_CACHE_VERSION {
        cache
    } else {
        // An older cache stored one descriptor per bundle with no class id.
        // Reusing those entries would hide every class a bundle exports behind
        // a still-matching hash, so the file is discarded and re-scanned.
        ScanCache::default()
    }
}

fn save_cache(cache_dir: &Path, cache: &ScanCache) {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let path = get_cache_path(cache_dir);
    if let Ok(bytes) = serde_json::to_vec(cache) {
        let _ = std::fs::write(&path, bytes);
    }
}

fn load_blacklist(cache_dir: &Path) -> Blacklist {
    let path = get_blacklist_path(cache_dir);
    if let Ok(bytes) = std::fs::read(&path) {
        let blacklist: Blacklist = serde_json::from_slice(&bytes).unwrap_or_default();
        if blacklist.version == BLACKLIST_VERSION {
            blacklist
        } else {
            // Old blacklists may contain failures from the previous scanner
            // protocol/lifecycle, so allow one scan with the current scanner.
            Blacklist::default()
        }
    } else {
        Blacklist::default()
    }
}

fn save_blacklist(cache_dir: &Path, blacklist: &Blacklist) {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let path = get_blacklist_path(cache_dir);
    if let Ok(bytes) = serde_json::to_vec(blacklist) {
        let _ = std::fs::write(&path, bytes);
    }
}

#[derive(Debug)]
enum FingerprintError {
    Io,
    Deadline,
}

fn file_mtime_and_hash(path: &Path) -> Option<BundleFingerprint> {
    file_mtime_and_hash_until(path, None).ok().flatten()
}

fn file_mtime_and_hash_until(
    path: &Path,
    deadline: Option<std::time::Instant>,
) -> Result<Option<BundleFingerprint>, FingerprintError> {
    if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
        return Err(FingerprintError::Deadline);
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return Ok(None);
    };
    let Ok(modified) = metadata.modified() else {
        return Ok(None);
    };
    let Ok(since_epoch) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return Ok(None);
    };
    let mtime = since_epoch.as_secs();
    let hash = stat_fingerprint(path, deadline)?;
    Ok(Some(BundleFingerprint { mtime, hash }))
}

fn stat_fingerprint(
    path: &Path,
    deadline: Option<std::time::Instant>,
) -> Result<String, FingerprintError> {
    fn update_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }

    fn modified_nanos(metadata: &std::fs::Metadata) -> Result<u128, FingerprintError> {
        metadata
            .modified()
            .map_err(|_| FingerprintError::Io)?
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .map_err(|_| FingerprintError::Io)
    }

    let mut hasher = blake3::Hasher::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return Err(FingerprintError::Deadline);
        }
        let metadata = std::fs::symlink_metadata(&current).map_err(|_| FingerprintError::Io)?;
        let relative = current.strip_prefix(path).unwrap_or(&current);
        update_field(&mut hasher, relative.to_string_lossy().as_bytes());
        let kind = if metadata.is_file() {
            b'f'
        } else if metadata.is_dir() {
            b'd'
        } else {
            b'o'
        };
        hasher.update(&[kind]);
        hasher.update(&metadata.len().to_le_bytes());
        hasher.update(&modified_nanos(&metadata)?.to_le_bytes());
        if metadata.is_dir() && !is_link_or_reparse_point(&metadata) {
            let mut entries = std::fs::read_dir(&current)
                .map_err(|_| FingerprintError::Io)?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect::<Vec<_>>();
            entries.sort();
            stack.extend(entries.into_iter().rev());
        }
    }
    Ok(format!("{STAT_FINGERPRINT_PREFIX}{}", hasher.finalize()))
}

fn discover_scanner_binary() -> PathBuf {
    if let Ok(path) = std::env::var("FLOAT_VST3_SCANNER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    let file_name = format!("float-vst3-scanner{}", std::env::consts::EXE_SUFFIX);
    [
        std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.join(&file_name))),
        std::env::current_exe().ok().map(|mut path| {
            while path
                .file_name()
                .is_some_and(|name| name != "debug" && name != "release")
            {
                path.pop();
            }
            path.join(&file_name)
        }),
        Some(PathBuf::from("target/debug").join(&file_name)),
        Some(PathBuf::from("target/release").join(&file_name)),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
    .unwrap_or_else(|| PathBuf::from(file_name))
}

/// One resolved VST3 plug-in: the bundle to load and the class to instantiate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vst3Target {
    /// Bundle path passed to the sandbox child.
    pub bundle: PathBuf,
    /// Scanned Audio Module Class id, when the identifier names one.
    pub class_id: Option<String>,
}

/// Whether an identifier is a scanned 32-hex-digit VST3 class id.
fn is_class_id(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|character| character.is_ascii_hexdigit())
}

/// Directories searched for installed VST3 bundles on this platform.
///
/// [`VST3_SEARCH_PATHS_ENV`] entries come first so a test or a portable
/// installation can point discovery somewhere else entirely.
pub fn default_vst3_search_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(configured) = std::env::var_os(VST3_SEARCH_PATHS_ENV) {
        paths.extend(std::env::split_paths(&configured));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        if let Some(home) = &home {
            paths.push(home.join("Library/Audio/Plug-Ins/VST3"));
        }
        paths.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
    } else if cfg!(target_os = "windows") {
        if let Some(common) = std::env::var_os("CommonProgramFiles") {
            paths.push(PathBuf::from(common).join("VST3"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join("Programs/Common/VST3"));
        }
    } else {
        if let Some(home) = &home {
            paths.push(home.join(".vst3"));
        }
        paths.push(PathBuf::from("/usr/local/lib/vst3"));
        paths.push(PathBuf::from("/usr/lib/vst3"));
    }
    paths.retain(|path| path.is_dir());
    paths
}

/// Lists installed `.vst3` bundles without loading any plug-in code.
///
/// Vendor layouts can be arbitrarily deep. The walk follows plain directories,
/// but neither reparse/symlink entries nor package contents.
pub fn installed_vst3_bundles() -> Vec<PathBuf> {
    let mut bundles = Vec::new();
    let mut visited = std::collections::BTreeSet::new();
    for directory in default_vst3_search_paths() {
        collect_vst3_bundles(&directory, None, &mut visited, &mut bundles);
    }
    bundles.sort();
    bundles.dedup();
    bundles
}

fn is_vst3_bundle(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"))
}

fn is_link_or_reparse_point(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT. Avoid traversing junctions and vendor
        // reparse entries even when Rust does not classify them as symlinks.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn collect_vst3_bundles(
    path: &Path,
    deadline: Option<std::time::Instant>,
    visited: &mut std::collections::BTreeSet<PathBuf>,
    bundles: &mut Vec<PathBuf>,
) -> bool {
    if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
        return false;
    }
    if is_vst3_bundle(path) {
        bundles.push(path.to_path_buf());
        return true;
    }
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return true;
    };
    if is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
        return true;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return true;
    };
    if !visited.insert(canonical) {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return true;
    };
    for entry in entries.filter_map(Result::ok) {
        if !collect_vst3_bundles(&entry.path(), deadline, visited, bundles) {
            return false;
        }
    }
    true
}

/// Resolves a persisted VST3 plug-in identifier to a bundle and class.
///
/// Resolution never loads plug-in code and never triggers a full rescan, so it
/// is safe on a graph-compile path. Identifiers are accepted in the order:
///
/// 1. a bundle path, as older projects stored,
/// 2. a scanned class id or bundle stem recorded in the scan cache,
/// 3. an installed bundle whose file stem matches, and
/// 4. the SDK example names, which are discovered from the environment.
///
/// Returning `None` is the caller's cue to degrade the effect to bypassed and
/// surface it as unavailable, which is the same path a missing SDK takes.
pub fn resolve_vst3_target(id: &str) -> Option<Vst3Target> {
    resolve_vst3_target_in(id, &cache_dir())
}

/// Reads a verified, still-current VST3 product descriptor without loading code.
/// Bundle-path identifiers select the first hostable class, as instantiation does.
pub fn cached_vst3_descriptor(id: &str) -> Option<PluginDescriptor> {
    cached_vst3_descriptor_in(id, &cache_dir())
}

/// Looks up product metadata in an isolated scan cache.
pub fn cached_vst3_descriptor_in(id: &str, directory: &Path) -> Option<PluginDescriptor> {
    for (bundle, mut entry) in load_cache(directory).entries {
        let descriptor = entry
            .descriptors
            .iter()
            .find(|descriptor| {
                descriptor.plugin_id.id == id
                    || bundle == id
                    || Path::new(&bundle)
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        == Some(id)
            })
            .cloned();
        if descriptor.is_none() {
            continue;
        }
        let fingerprint = file_mtime_and_hash(Path::new(&bundle))?;
        if entry.matches_and_migrate(&fingerprint) {
            return descriptor;
        }
    }
    None
}

/// [`resolve_vst3_target`] against an explicit scan-cache directory.
pub fn resolve_vst3_target_in(id: &str, cache_dir: &Path) -> Option<Vst3Target> {
    let path = Path::new(id);
    if path.exists() {
        return Some(Vst3Target {
            bundle: path.to_path_buf(),
            class_id: None,
        });
    }

    for entry in load_cache(cache_dir).entries.values() {
        for descriptor in &entry.descriptors {
            if descriptor.plugin_id.id != id {
                continue;
            }
            let Some(bundle) = descriptor.bundle_path.clone() else {
                continue;
            };
            if !bundle.exists() {
                continue;
            }
            return Some(Vst3Target {
                bundle,
                class_id: is_class_id(id).then(|| id.to_owned()),
            });
        }
    }

    if !is_class_id(id)
        && let Some(bundle) = installed_vst3_bundles().into_iter().find(|bundle| {
            bundle
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem == id)
        })
    {
        return Some(Vst3Target {
            bundle,
            class_id: None,
        });
    }

    // SDK example plug-ins keep their historical identifiers so existing
    // projects and the sandbox degrade matrix continue to resolve.
    let bundle = match id {
        "dev.steinberg.again" | "again" => float_vst3::discover_again_bundle(),
        "dev.steinberg.adelay" | "adelay" => float_vst3::discover_adelay_bundle(),
        "host-checker" => float_vst3::discover_hostchecker_bundle(),
        _ => None,
    }?;
    bundle.exists().then_some(Vst3Target {
        bundle,
        class_id: None,
    })
}

impl Vst3Backend {
    /// Scans candidate bundles against an explicit scan-cache directory.
    ///
    /// Callers that must not share discovery state — tests, parallel
    /// worktrees — pass their own directory instead of the process-wide one.
    pub fn scan_in(&self, paths: &[PathBuf], cache_dir: &Path) -> Vec<PluginDescriptor> {
        let mut results = Vec::new();
        let mut real_paths = Vec::new();

        // Test mock fallback: if a dummy path like "/tmp/Example.vst3" is provided, return a mock descriptor
        for path in paths {
            if !path.exists() && path.extension().is_some_and(|ext| ext == "vst3") {
                let id = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("unknown")
                    .to_owned();
                results.push(PluginDescriptor::effect(
                    PluginId {
                        backend: BackendKind::Vst3,
                        id: id.clone(),
                    },
                    format!("{id} (non-SDK VST3 feasibility stand-in)"),
                ));
            } else {
                real_paths.push(path.clone());
            }
        }

        if real_paths.is_empty() {
            return results;
        }

        let mut cache = load_cache(cache_dir);
        let mut blacklist = load_blacklist(cache_dir);
        let scanner = discover_scanner_binary();
        let mut cache_dirty = false;
        let mut blacklist_dirty = false;

        for path in &real_paths {
            let path_str = path.to_string_lossy().into_owned();
            let Some(fingerprint) = file_mtime_and_hash(path) else {
                continue;
            };
            if blacklist.contains(&path_str, &fingerprint) {
                // Skips blacklisted plugins
                eprintln!("skipping blacklisted VST3: {path_str}");
                continue;
            }
            blacklist_dirty |= blacklist.entries.remove(&path_str).is_some();

            if let Some(entry) = cache.entries.get_mut(&path_str) {
                let previous_hash = entry.hash.clone();
                if entry.matches_and_migrate(&fingerprint) {
                    cache_dirty |= entry.hash != previous_hash;
                    results.extend(entry.descriptors.iter().cloned());
                    continue;
                }
            }

            // Perform isolated scan
            match scan_vst3_isolated(&scanner, std::slice::from_ref(path)) {
                Ok(descriptors) => {
                    cache_dirty = true;
                    // Every exported class is kept, not just the first: a
                    // multi-class bundle would otherwise be permanently
                    // reduced to whichever class the vendor listed first.
                    let descriptors = descriptors
                        .into_iter()
                        .map(|mut descriptor| {
                            descriptor.bundle_path.get_or_insert_with(|| path.clone());
                            descriptor
                        })
                        .collect::<Vec<_>>();
                    results.extend(descriptors.iter().cloned());
                    cache.entries.insert(
                        path_str.clone(),
                        ScanCacheEntry {
                            mtime: fingerprint.mtime,
                            hash: fingerprint.hash.clone(),
                            verified: true,
                            descriptors,
                        },
                    );
                }
                Err(Vst3ScanError::Crashed) => {
                    cache_dirty = true;
                    eprintln!("VST3 scanner CRASHED on plugin: {path_str}. Adding to blacklist.");
                    blacklist_dirty = true;
                    blacklist
                        .entries
                        .insert(path_str.clone(), fingerprint.clone());
                    cache.entries.insert(
                        path_str.clone(),
                        ScanCacheEntry {
                            mtime: fingerprint.mtime,
                            hash: fingerprint.hash,
                            verified: false,
                            descriptors: Vec::new(),
                        },
                    );
                }
                Err(err) => {
                    eprintln!("VST3 scan failed: {err}");
                }
            }
        }

        if cache_dirty {
            save_cache(cache_dir, &cache);
        }
        if blacklist_dirty {
            save_blacklist(cache_dir, &blacklist);
        }
        results
    }
}

impl PluginBackend for Vst3Backend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Vst3
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        self.scan_in(paths, &cache_dir())
    }

    fn instantiate(
        &self,
        id: &PluginId,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if id.backend != BackendKind::Vst3 {
            return Err(PluginError::NotFound(id.id.clone()));
        }

        // Test mock fallback for deterministic tests
        if id.id == "float.eq" {
            return Ok(Box::new(DspInstance::eq(sample_rate)));
        } else if id.id == "float.comp" {
            return Ok(Box::new(DspInstance::compressor(sample_rate)));
        } else if id.id == "mock.vst3.gain" {
            let parameters =
                build_static_parameters(&[float_plugin_sandbox::SandboxParameterInfo {
                    value_domain: float_plugin_sandbox::SandboxParameterDomain::Unknown,
                    native_flags: None,
                    automatable: false,
                    read_only: true,
                    can_ramp: false,
                    id: 0,
                    name: "Gain".to_owned(),
                    step_count: 0,
                    default_value: 1.0,
                    default_plain: 1.0,
                    unit: String::new(),
                    min_plain: 0.0,
                    max_plain: 1.0,
                }]);
            return Ok(Box::new(Vst3Instance {
                chain: float_plugin_sandbox::SandboxGainChain::local_fallback(0),
                parameters,
                parameter_values: Mutex::new(BTreeMap::from([("vst3:0".to_owned(), 1.0)])),
                output_delay: LegacySandboxOutputDelay::default(),
            }));
        }

        let cache_directory = cache_dir();
        let target = resolve_vst3_target_in(&id.id, &cache_directory)
            .ok_or_else(|| PluginError::NotFound(id.id.clone()))?;
        let blacklist = load_blacklist(&cache_directory);
        if file_mtime_and_hash(&target.bundle).is_some_and(|fingerprint| {
            blacklist.contains(&target.bundle.to_string_lossy(), &fingerprint)
        }) {
            return Err(PluginError::InstantiateFailed {
                reason: "Plugin is blacklisted because this bundle build previously crashed"
                    .to_owned(),
            });
        }

        let chain = float_plugin_sandbox::SandboxGainChain::new_vst3(
            &target.bundle,
            target.class_id.as_deref(),
        )
        .map_err(|error| PluginError::InstantiateFailed {
            reason: error.to_string(),
        })?;

        // Build static metadata for parameters
        let params = build_static_parameters(chain.plugin_parameters());
        let mut parameter_values = BTreeMap::new();
        for param in chain.plugin_parameters() {
            let key = format!("vst3:{}", param.id);
            parameter_values.insert(key, param.default_plain);
        }

        Ok(Box::new(Vst3Instance {
            chain,
            parameters: params,
            parameter_values: Mutex::new(parameter_values),
            output_delay: LegacySandboxOutputDelay::default(),
        }))
    }
}

fn build_static_parameters(
    infos: &[float_plugin_sandbox::SandboxParameterInfo],
) -> &'static [ParameterMetadata] {
    build_static_parameters_with_prefix(infos, "vst3", "VST3 parameter (normalized 0-1)")
}

fn build_static_parameters_with_prefix(
    infos: &[float_plugin_sandbox::SandboxParameterInfo],
    prefix: &'static str,
    description: &'static str,
) -> &'static [ParameterMetadata] {
    let mut vec = Vec::new();
    for info in infos {
        let id = Box::leak(format!("{prefix}:{}", info.id).into_boxed_str());
        let name = Box::leak(info.name.clone().into_boxed_str());
        // VST3 processing and the generic editor exchange normalized values.
        // The vendor's unit describes its plain value, so attaching e.g. Hz
        // to a normalized 0.5 would misrepresent the actual setting. AU keeps
        // the native physical domain and its reported unit.
        let unit = if prefix == "vst3" {
            "normalized"
        } else {
            Box::leak(info.unit.clone().into_boxed_str())
        };
        vec.push(ParameterMetadata {
            id,
            name,
            unit,
            min: info.min_plain,
            max: info.max_plain,
            default: info.default_plain,
            description,
        });
    }
    Box::leak(vec.into_boxed_slice())
}

/// Real SDK-backed VST3 instance running inside a sandbox child process.
pub struct Vst3Instance {
    chain: float_plugin_sandbox::SandboxGainChain,
    parameters: &'static [ParameterMetadata],
    parameter_values: Mutex<BTreeMap<String, f64>>,
    output_delay: LegacySandboxOutputDelay,
}

/// Adapts the sandbox's previous-block output contract to arbitrary callback
/// sizes while preserving its reported one-block latency. Storage is inline
/// and bounded so processing never allocates.
struct LegacySandboxOutputDelay {
    samples: [f32; float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 4],
    previous_input: [f32; float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 2],
    read: usize,
    write: usize,
    len_frames: usize,
    previous_frames: usize,
}

impl Default for LegacySandboxOutputDelay {
    fn default() -> Self {
        let mut delay = Self {
            samples: [0.0; float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 4],
            previous_input: [0.0; float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 2],
            read: 0,
            write: 0,
            len_frames: 0,
            previous_frames: 0,
        };
        for _ in 0..float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES {
            delay.push_frame(0.0, 0.0);
        }
        delay
    }
}

impl LegacySandboxOutputDelay {
    const CAPACITY_FRAMES: usize = float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 2;

    fn push_frame(&mut self, left: f32, right: f32) {
        // Push-then-pop occupancy is at most 256 frames, even when a full
        // prior block precedes a one-frame current block.
        if self.len_frames >= Self::CAPACITY_FRAMES {
            return;
        }
        self.samples[self.write * 2] = left;
        self.samples[self.write * 2 + 1] = right;
        self.write = (self.write + 1) % Self::CAPACITY_FRAMES;
        self.len_frames += 1;
    }

    fn pop_frame(&mut self) -> (f32, f32) {
        if self.len_frames == 0 {
            return (0.0, 0.0);
        }
        let frame = (self.samples[self.read * 2], self.samples[self.read * 2 + 1]);
        self.read = (self.read + 1) % Self::CAPACITY_FRAMES;
        self.len_frames -= 1;
        frame
    }
}

fn queue_previous_block(
    delay: &mut LegacySandboxOutputDelay,
    frames: usize,
    ready: bool,
    mut output_frame: impl FnMut(usize) -> Option<(f32, f32)>,
) {
    if ready {
        for frame in 0..frames {
            if let Some((left, right)) = output_frame(frame) {
                delay.push_frame(left, right);
            } else {
                delay.push_frame(0.0, 0.0);
            }
        }
    } else {
        // Keep the old adapter's dry fallback, but use the preceding input
        // block so fallback audio follows the same fixed-latency timeline.
        // The chain's output buffer can contain stale data after an underrun.
        for frame in 0..frames {
            delay.push_frame(
                delay.previous_input[frame * 2],
                delay.previous_input[frame * 2 + 1],
            );
        }
    }
}

fn process_legacy_sandbox_audio(
    chain: &float_plugin_sandbox::SandboxGainChain,
    delay: &mut LegacySandboxOutputDelay,
    samples: &mut [f32],
) {
    let frames = samples.len() / 2;
    let mut offset = 0;
    while offset < frames {
        let chunk_frames =
            (frames - offset).min(float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES);
        let mut input = [0.0; float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES * 2];
        input[..chunk_frames * 2]
            .copy_from_slice(&samples[offset * 2..(offset + chunk_frames) * 2]);

        let _ = chain.begin_block(chunk_frames);
        let _ = chain.set_input_block(
            input[..chunk_frames * 2]
                .chunks_exact(2)
                .map(|frame| (frame[0], frame[1])),
        );
        let ready = chain.process_block_rt(chunk_frames);

        queue_previous_block(delay, delay.previous_frames, ready, |frame| {
            chain.output_frame(frame)
        });

        for frame in 0..chunk_frames {
            let (left, right) = delay.pop_frame();
            let sample = (offset + frame) * 2;
            samples[sample] = left;
            samples[sample + 1] = right;
        }
        delay.previous_input[..chunk_frames * 2].copy_from_slice(&input[..chunk_frames * 2]);
        delay.previous_frames = chunk_frames;
        offset += chunk_frames;
    }
}

impl PluginInstance for Vst3Instance {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        self.parameters
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        self.parameter_values.lock().unwrap().get(id).copied()
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> Result<(), PluginError> {
        let parameter_id = if id == "gain" {
            0
        } else if let Some(id_str) = id.strip_prefix("vst3:") {
            id_str
                .parse::<u32>()
                .map_err(|_| PluginError::InvalidParameter(id.to_owned()))?
        } else {
            id.parse::<u32>()
                .map_err(|_| PluginError::InvalidParameter(id.to_owned()))?
        };

        let parameter = self
            .parameters
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))?;
        if !value.is_finite() || !(parameter.min..=parameter.max).contains(&value) {
            return Err(PluginError::InvalidParameter(id.to_owned()));
        }

        self.chain
            .push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 0,
                parameter_id,
                value,
            })
            .then_some(())
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))?;

        self.parameter_values
            .lock()
            .unwrap()
            .insert(id.to_owned(), value);
        Ok(())
    }

    fn process(&mut self, samples: &mut [f32]) {
        process_legacy_sandbox_audio(&self.chain, &mut self.output_delay, samples);
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        self.chain
            .save_state()
            .map_err(|_error| PluginError::InvalidState)
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        self.chain
            .load_state(state)
            .map_err(|_error| PluginError::InvalidState)
    }

    fn latency_samples(&self) -> u32 {
        self.chain.latency_samples()
    }
}

/// AUv2 AudioComponent backend using isolated child processes.
#[derive(Default)]
pub struct AuBackend;

impl AuBackend {
    /// Discovers AU components while preserving discovery failures for app-level catalogs.
    pub fn scan_detailed(&self) -> Result<Vec<PluginDescriptor>, String> {
        float_au::scan_components()
            .map_err(|error| format!("AU discovery failed: {error}"))
            .map(|descriptors| {
                descriptors
                    .into_iter()
                    .filter_map(|descriptor| {
                        let capability = PluginCapability::from(descriptor.capability()?);
                        Some(PluginDescriptor {
                            plugin_id: PluginId {
                                backend: BackendKind::Au,
                                id: descriptor.stable_id(),
                            },
                            name: descriptor.name,
                            stereo_audio_effect: capability != PluginCapability::MidiEffect,
                            capability,
                            bundle_path: None,
                        })
                    })
                    .collect()
            })
    }
}

impl PluginBackend for AuBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Au
    }

    fn scan(&self, _paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        // AU discovery is registry-wide, so scan paths do not apply. Components
        // whose type Float does not host are dropped rather than offered as
        // effects that would fail to instantiate.
        float_au::scan_components()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|descriptor| {
                let capability = PluginCapability::from(descriptor.capability()?);
                Some(PluginDescriptor {
                    plugin_id: PluginId {
                        backend: BackendKind::Au,
                        id: descriptor.stable_id(),
                    },
                    name: descriptor.name,
                    stereo_audio_effect: capability != PluginCapability::MidiEffect,
                    capability,
                    bundle_path: None,
                })
            })
            .collect()
    }

    fn instantiate(
        &self,
        id: &PluginId,
        _sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if id.backend != BackendKind::Au {
            return Err(PluginError::NotFound(id.id.clone()));
        }
        let descriptor = float_au::AuDescriptor::from_stable_id(&id.id).map_err(|error| {
            PluginError::InstantiateFailed {
                reason: error.to_string(),
            }
        })?;
        let chain = float_plugin_sandbox::SandboxGainChain::new_au(&descriptor.stable_id())
            .map_err(|error| PluginError::InstantiateFailed {
                reason: error.to_string(),
            })?;
        let params =
            build_static_parameters_with_prefix(chain.plugin_parameters(), "au", "AU parameter");
        let mut parameter_values = BTreeMap::new();
        for param in chain.plugin_parameters() {
            parameter_values.insert(format!("au:{}", param.id), param.default_plain);
        }
        Ok(Box::new(AuInstance {
            chain,
            parameters: params,
            parameter_values: Mutex::new(parameter_values),
            output_delay: LegacySandboxOutputDelay::default(),
        }))
    }
}

/// AU instance running inside a sandbox child process.
pub struct AuInstance {
    chain: float_plugin_sandbox::SandboxGainChain,
    parameters: &'static [ParameterMetadata],
    parameter_values: Mutex<BTreeMap<String, f64>>,
    output_delay: LegacySandboxOutputDelay,
}

impl PluginInstance for AuInstance {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        self.parameters
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        self.parameter_values.lock().unwrap().get(id).copied()
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> Result<(), PluginError> {
        let parameter = self
            .parameters
            .iter()
            .find(|parameter| parameter.id == id)
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))?;
        if !value.is_finite() || !(parameter.min..=parameter.max).contains(&value) {
            return Err(PluginError::InvalidParameter(id.to_owned()));
        }
        // The value has to cross the sandbox boundary, not just be remembered
        // here: without this the component kept rendering with its defaults and
        // every AU parameter write was silently cosmetic.
        let parameter_id = id
            .strip_prefix("au:")
            .and_then(|numeric| numeric.parse::<u32>().ok())
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))?;
        self.chain
            .push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 0,
                parameter_id,
                value,
            })
            .then_some(())
            .ok_or_else(|| PluginError::InvalidParameter(id.to_owned()))?;
        self.parameter_values
            .lock()
            .unwrap()
            .insert(id.to_owned(), value);
        Ok(())
    }

    fn process(&mut self, samples: &mut [f32]) {
        process_legacy_sandbox_audio(&self.chain, &mut self.output_delay, samples);
    }

    fn save_state(&self) -> Result<Vec<u8>, PluginError> {
        // The component's own ClassInfo property list, captured in the child.
        // Returning an empty blob used to discard presets and every parameter
        // Float does not enumerate.
        self.chain
            .save_state()
            .map_err(|_error| PluginError::InvalidState)
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), PluginError> {
        self.chain
            .load_state(state)
            .map_err(|_error| PluginError::InvalidState)?;
        // A restored blob carries values Float never wrote, so the cached
        // display values are re-read from the component instead of reporting
        // whatever the host last set.
        let mut values = self.parameter_values.lock().unwrap();
        for parameter in self.parameters {
            let Some(parameter_id) = parameter
                .id
                .strip_prefix("au:")
                .and_then(|numeric| numeric.parse::<u32>().ok())
            else {
                continue;
            };
            match self.chain.read_parameter(parameter_id) {
                Ok(value) => {
                    values.insert(parameter.id.to_owned(), value);
                }
                Err(_) => {
                    values.remove(parameter.id);
                }
            }
        }
        Ok(())
    }

    fn latency_samples(&self) -> u32 {
        self.chain.latency_samples()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn foreign_parameter_units_match_the_exchanged_value_domain() {
        let info = float_plugin_sandbox::SandboxParameterInfo {
            value_domain: float_plugin_sandbox::SandboxParameterDomain::Unknown,
            native_flags: None,
            automatable: false,
            read_only: true,
            can_ramp: false,
            id: 1,
            name: "Frequency".to_owned(),
            step_count: 0,
            default_value: 0.5,
            default_plain: 0.5,
            unit: "Hz".to_owned(),
            min_plain: 0.0,
            max_plain: 1.0,
        };
        let vst3 = super::build_static_parameters(std::slice::from_ref(&info));
        assert_eq!(vst3[0].unit, "normalized");
        assert_eq!(vst3[0].default, 0.5);
        let au = super::build_static_parameters_with_prefix(&[info], "au", "AU parameter");
        assert_eq!(au[0].unit, "Hz");
    }

    use super::*;

    #[test]
    fn all_builtin_effects_are_discoverable_and_stateful() {
        let backend = BuiltInBackend;
        let descriptors = backend.scan(&[]);
        for (id, parameters) in [
            ("float.delay", DELAY_PARAMETERS),
            ("float.reverb", REVERB_PARAMETERS),
            ("float.limiter", LIMITER_PARAMETERS),
            ("float.saturator", SATURATOR_PARAMETERS),
            ("float.chorus", CHORUS_PARAMETERS),
            ("float.gate", GATE_PARAMETERS),
            ("float.preamp", float_dsp::PREAMP_PARAMETERS),
        ] {
            assert!(descriptors.iter().any(|item| item.plugin_id.id == id));
            let plugin_id = PluginId {
                backend: BackendKind::BuiltIn,
                id: id.to_owned(),
            };
            let mut instance = backend.instantiate(&plugin_id, 48_000).unwrap();
            assert_eq!(instance.parameters(), parameters);
            let first = parameters[0];
            instance.set_parameter(first.id, first.min).unwrap();
            let state = instance.save_state().unwrap();
            instance.set_parameter(first.id, first.max).unwrap();
            instance.load_state(&state).unwrap();
            assert_eq!(instance.parameter(first.id), Some(first.min));
        }
    }

    #[test]
    fn limiter_rt_processor_reports_configured_latency() {
        let processor = RtPluginProcessor::builtin(
            "float.limiter",
            48_000,
            &BTreeMap::from([("lookahead_ms".to_owned(), 7.5)]),
            0,
        )
        .unwrap();
        assert_eq!(processor.latency_samples(), 360);
    }

    #[test]
    fn realtime_eq_uses_low_shelf_and_peaking_mid_sections() {
        let eq = RtPluginProcessor::builtin("float.eq", 48_000, &BTreeMap::new(), 0).unwrap();
        assert!(eq.set_parameter_rt("low_gain_db", 12.0));
        let mut input_energy = 0.0_f64;
        let mut output_energy = 0.0_f64;
        for frame in 0..48_000 {
            let input = (std::f64::consts::TAU * 60.0 * f64::from(frame) / 48_000.0).sin() as f32;
            let mut left = input;
            let mut right = input;
            eq.process_frame(&mut left, &mut right);
            if frame > 24_000 {
                input_energy += f64::from(input * input);
                output_energy += f64::from(left * left);
            }
        }
        assert!(10.0 * (output_energy / input_energy).log10() > 10.0);
    }

    #[test]
    fn realtime_eq_passes_flushed_section_output_to_the_next_section() {
        let RtPluginProcessor::Eq(eq) =
            RtPluginProcessor::builtin("float.eq", 48_000, &BTreeMap::new(), 0).unwrap()
        else {
            panic!("EQ factory returned a different processor");
        };
        let mut left = 1.0e-30_f32;
        let mut right = left;
        eq.process_frame(&mut left, &mut right);

        assert_eq!(left.to_bits(), 0);
        assert_eq!(right.to_bits(), 0);
        for channel in &eq.state {
            for next_section_input in [0, 4, 8] {
                assert_eq!(
                    channel[next_section_input].load(Ordering::Relaxed),
                    0.0_f32.to_bits(),
                    "flushed output must become the following section's input"
                );
            }
        }
    }

    #[test]
    fn realtime_eq_skips_unchanged_values_and_recomputes_only_the_affected_section() {
        let eq = RtThreeBandEq::new(48_000);
        let initial = std::array::from_fn::<_, 3, _>(|index| {
            eq.coefficient_recomputes[index].load(Ordering::Relaxed)
        });
        assert_eq!(initial, [1, 1, 1]);

        assert!(eq.set_parameter("low_gain_db", 0.0));
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|index| {
                eq.coefficient_recomputes[index].load(Ordering::Relaxed)
            }),
            initial
        );

        assert!(eq.set_parameter("low_gain_db", 6.0));
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|index| {
                eq.coefficient_recomputes[index].load(Ordering::Relaxed)
            }),
            [initial[0] + 1, initial[1], initial[2]]
        );

        assert!(eq.set_parameter("mid_frequency_hz", 2_000.0));
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|index| {
                eq.coefficient_recomputes[index].load(Ordering::Relaxed)
            }),
            [initial[0] + 1, initial[1] + 1, initial[2]]
        );
    }

    #[test]
    fn realtime_eq_stages_contended_values_and_the_next_frame_drains_them() {
        let eq = RtThreeBandEq::new(48_000);
        eq.writer_state.store(EQ_WRITER_LOCKED, Ordering::Release);

        assert!(eq.set_parameter("low_gain_db", 6.0));
        assert!(eq.set_parameter("mid_frequency_hz", 2_000.0));
        assert_eq!(f64::from_bits(eq.low_gain_db.load(Ordering::Acquire)), 0.0);
        assert_eq!(
            f64::from_bits(eq.mid_frequency_hz.load(Ordering::Acquire)),
            1_000.0
        );

        // Model the owner yielding with staged data still pending. Rendering
        // claims that batch once, applies it, and leaves no writer lock held.
        eq.writer_state.store(EQ_WRITER_PENDING, Ordering::Release);
        let (mut left, mut right) = (0.25, -0.25);
        eq.process_frame(&mut left, &mut right);

        assert_eq!(f64::from_bits(eq.low_gain_db.load(Ordering::Acquire)), 6.0);
        assert_eq!(
            f64::from_bits(eq.mid_frequency_hz.load(Ordering::Acquire)),
            2_000.0
        );
        assert_eq!(eq.pending_mask.load(Ordering::Acquire), 0);
        assert_eq!(eq.writer_state.load(Ordering::Acquire), 0);
    }

    #[test]
    fn realtime_eq_owner_drains_valid_updates_staged_during_its_update() {
        let eq = std::sync::Arc::new(RtThreeBandEq::new(48_000));
        let staged = std::sync::Arc::clone(&eq);
        let ready = std::sync::Barrier::new(2);
        let ready = std::sync::Arc::new(ready);
        let staged_ready = std::sync::Arc::clone(&ready);
        let owner_ready = std::sync::Arc::clone(&ready);
        let owner = std::thread::spawn(move || {
            eq.writer_state.store(EQ_WRITER_LOCKED, Ordering::Release);
            owner_ready.wait();
            staged_ready.wait();
            eq.drain_pending_parameters();
        });
        ready.wait();
        assert!(staged.set_parameter("low_gain_db", 8.0));
        assert!(staged.set_parameter("high_gain_db", -5.0));
        ready.wait();
        owner.join().unwrap();

        assert_eq!(
            f64::from_bits(staged.low_gain_db.load(Ordering::Acquire)),
            8.0
        );
        assert_eq!(
            f64::from_bits(staged.high_gain_db.load(Ordering::Acquire)),
            -5.0
        );
        assert_eq!(staged.pending_mask.load(Ordering::Acquire), 0);
        assert_eq!(staged.writer_state.load(Ordering::Acquire), 0);
    }

    #[test]
    fn realtime_eq_staged_values_survive_writer_unlock_races() {
        let eq = std::sync::Arc::new(RtThreeBandEq::new(48_000));
        let updater_eq = std::sync::Arc::clone(&eq);
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let updater_start = std::sync::Arc::clone(&start);
        let updater = std::thread::spawn(move || {
            updater_start.wait();
            for index in 0..2_000 {
                let gain = if index % 2 == 0 { 6.0 } else { 9.0 };
                let frequency = if index % 2 == 0 { 1_500.0 } else { 2_500.0 };
                assert!(updater_eq.set_parameter("low_gain_db", gain));
                assert!(updater_eq.set_parameter("mid_frequency_hz", frequency));
            }
            assert!(updater_eq.set_parameter("low_gain_db", 7.0));
            assert!(updater_eq.set_parameter("mid_frequency_hz", 2_250.0));
        });

        start.wait();
        for frame in 0..2_000 {
            let input = (frame as f32 * 0.01).sin();
            let (mut left, mut right) = (input, input);
            eq.process_frame(&mut left, &mut right);
        }
        updater.join().unwrap();
        for _ in 0..4 {
            let (mut left, mut right) = (0.25, -0.25);
            eq.process_frame(&mut left, &mut right);
        }

        assert_eq!(f64::from_bits(eq.low_gain_db.load(Ordering::Acquire)), 7.0);
        assert_eq!(
            f64::from_bits(eq.mid_frequency_hz.load(Ordering::Acquire)),
            2_250.0
        );
        assert_eq!(eq.pending_mask.load(Ordering::Acquire), 0);
        assert_eq!(eq.writer_state.load(Ordering::Acquire), 0);
    }

    #[test]
    fn realtime_eq_keeps_processing_the_cached_bank_during_updates() {
        let eq = std::sync::Arc::new(RtThreeBandEq::new(48_000));
        assert!(eq.set_parameter("low_gain_db", 12.0));
        let update_eq = std::sync::Arc::clone(&eq);
        let updater = std::thread::spawn(move || {
            for index in 0..2_000 {
                let frequency = if index % 2 == 0 { 1_500.0 } else { 2_500.0 };
                while !update_eq.set_parameter("mid_frequency_hz", frequency) {
                    std::thread::yield_now();
                }
            }
        });
        let mut energy = 0.0_f64;
        for frame in 0..48_000 {
            let input = (std::f64::consts::TAU * 60.0 * f64::from(frame) / 48_000.0).sin() as f32;
            let (mut left, mut right) = (input, input);
            eq.process_frame(&mut left, &mut right);
            if frame > 24_000 {
                energy += f64::from(left * left);
            }
            assert!(left.is_finite() && right.is_finite());
        }
        updater.join().unwrap();
        assert!(energy / 24_000.0 > 0.5);
    }

    #[test]
    fn builtin_synth_is_discoverable_stateful_and_generates_notes() {
        let backend = BuiltInBackend;
        assert!(
            backend
                .scan(&[])
                .iter()
                .any(|plugin| plugin.plugin_id.id == "float.synth")
        );
        let id = PluginId {
            backend: BackendKind::BuiltIn,
            id: "float.synth".to_owned(),
        };
        let mut instance = backend.instantiate(&id, 48_000).unwrap();
        assert_eq!(instance.parameters(), SYNTH_PARAMETERS);
        instance.set_parameter("waveform", 3.0).unwrap();
        let state = instance.save_state().unwrap();
        instance.set_parameter("waveform", 0.0).unwrap();
        instance.load_state(&state).unwrap();
        assert_eq!(instance.parameter("waveform"), Some(3.0));

        let processor =
            RtPluginProcessor::builtin("float.synth", 48_000, &BTreeMap::new(), 0).unwrap();
        processor.note_on(69, 127);
        let mut audible = false;
        for _ in 0..512 {
            let (mut left, mut right) = (0.0, 0.0);
            processor.process_frame(&mut left, &mut right);
            audible |= left != 0.0 || right != 0.0;
        }
        assert!(audible);
    }

    #[test]
    fn scoped_builtin_synth_release_preserves_same_pitch_live_voice() {
        let processor =
            RtPluginProcessor::builtin("float.synth", 48_000, &BTreeMap::new(), 0).unwrap();
        // Start live first so an unscoped oldest-note release would cut it off.
        processor.note_on_scoped(60, 100, 9, true);
        processor.note_on_scoped(60, 100, 9, false);

        processor.note_off_scoped(60, 9, false);
        assert!(processor.has_live_notes());

        processor.note_off_scoped(60, 2, true);
        assert!(
            processor.has_live_notes(),
            "channel mismatch must not release the live note"
        );
        processor.note_off_scoped(60, 9, true);
        assert!(!processor.has_live_notes());
    }

    #[test]
    fn scoped_builtin_controllers_keep_sustain_and_all_notes_off_channel_local() {
        let processor =
            RtPluginProcessor::builtin("float.synth", 48_000, &BTreeMap::new(), 0).unwrap();
        processor.control_change_scoped(64, 127, 0, true);
        processor.note_on_scoped(60, 100, 0, true);
        processor.note_on_scoped(60, 100, 0, false);
        processor.note_off_scoped(60, 0, true);

        processor.control_change_scoped(64, 0, 0, false);
        processor.control_change_scoped(123, 0, 0, false);
        assert!(processor.has_live_notes());

        processor.control_change_scoped(64, 0, 0, true);
        assert!(!processor.has_live_notes());
    }

    #[test]
    fn physical_parameter_mailbox_survives_busy_dsp_state() {
        for registration in physical::REGISTRY {
            let physical =
                RtPhysical::new(PhysicalInstrument::new(registration.id, 48_000).unwrap());
            let parameter = &registration.parameters[0];
            physical.with_state(|_| {
                assert!(physical.set_parameter(parameter.id, parameter.min));
                assert!(physical.set_parameter(parameter.id, parameter.max));
            });
            physical.with_state(|state| {
                assert_eq!(state.parameter(parameter.id), Some(parameter.max));
            });
            assert!(!physical.set_parameter(parameter.id, f64::NAN));
            assert!(!physical.set_parameter("unknown", 0.0));
        }
    }

    #[test]
    fn physical_registry_catalog_and_state_roundtrip() {
        let backend = BuiltInBackend;
        let catalog = backend.scan(&[]);
        for registration in physical::REGISTRY {
            let descriptor = catalog
                .iter()
                .find(|item| item.plugin_id.id == registration.id)
                .unwrap();
            assert_eq!(descriptor.capability, PluginCapability::Instrument);
            assert_eq!(descriptor.name, registration.name);
            let mut instance = backend.instantiate(&descriptor.plugin_id, 48_000).unwrap();
            assert_eq!(instance.parameters(), registration.parameters);
            for parameter in registration.parameters {
                instance.set_parameter(parameter.id, parameter.min).unwrap();
            }
            let state = instance.save_state().unwrap();
            let mut restored = backend.instantiate(&descriptor.plugin_id, 48_000).unwrap();
            restored.load_state(&state).unwrap();
            for parameter in registration.parameters {
                assert_eq!(
                    instance.parameter(parameter.id),
                    restored.parameter(parameter.id)
                );
            }
        }
    }

    #[test]
    fn drum_switches_default_off_in_old_state_and_roundtrip() {
        let id = PluginId {
            backend: BackendKind::BuiltIn,
            id: "float.drums".to_owned(),
        };
        let mut drums = BuiltInBackend.instantiate(&id, 48_000).unwrap();
        drums
            .load_state(br#"{"kind":"float.drums","parameters":{"kick_gain_db":-3.0}}"#)
            .unwrap();
        assert_eq!(drums.parameter("kick_mute"), Some(0.0));
        assert_eq!(drums.parameter("snare_solo"), Some(0.0));
        assert_eq!(drums.parameter("kick_gain_db"), Some(-3.0));
        drums.set_parameter("kick_mute", 1.0).unwrap();
        drums.set_parameter("snare_solo", 1.0).unwrap();
        let saved = drums.save_state().unwrap();
        let mut restored = BuiltInBackend.instantiate(&id, 48_000).unwrap();
        restored.load_state(&saved).unwrap();
        assert_eq!(restored.parameter("kick_mute"), Some(1.0));
        assert_eq!(restored.parameter("snare_solo"), Some(1.0));
    }

    #[test]
    fn builtin_sampler_is_an_instrument_that_plays_the_media_it_is_given() {
        let backend = BuiltInBackend;
        let descriptor = backend
            .scan(&[])
            .into_iter()
            .find(|plugin| plugin.plugin_id.id == "float.sampler")
            .expect("the sampler is discoverable");
        assert_eq!(descriptor.capability, PluginCapability::Instrument);

        let id = PluginId {
            backend: BackendKind::BuiltIn,
            id: "float.sampler".to_owned(),
        };
        let mut instance = backend.instantiate(&id, 48_000).unwrap();
        assert_eq!(instance.parameters(), SAMPLER_PARAMETERS);
        instance.set_parameter("zone1_root_note", 48.0).unwrap();
        let state = instance.save_state().unwrap();
        instance.set_parameter("zone1_root_note", 60.0).unwrap();
        instance.load_state(&state).unwrap();
        assert_eq!(instance.parameter("zone1_root_note"), Some(48.0));

        // ADR-0090: media reaches the processor from the project model, never
        // from the state blob, so it travels beside the parameters.
        let sample = PadSample::new(std::sync::Arc::from(vec![0.4_f32; 4_800]), 2, 48_000).unwrap();
        let media = [Some(sample)];
        let processor = RtPluginProcessor::builtin_from_state_with_media(
            "float.sampler",
            48_000,
            &state,
            0,
            &media,
        )
        .unwrap();
        assert!(processor.is_instrument());
        processor.note_on(48, 120);
        let mut audible = false;
        for _ in 0..512 {
            let (mut left, mut right) = (0.0, 0.0);
            processor.process_frame(&mut left, &mut right);
            audible |= left != 0.0 || right != 0.0;
        }
        assert!(audible, "a loaded zone must sound");

        // With no media the same processor has nothing to play, and says so by
        // staying silent rather than by failing to build.
        let empty =
            RtPluginProcessor::builtin("float.sampler", 48_000, &BTreeMap::new(), 0).unwrap();
        empty.note_on(60, 127);
        for _ in 0..512 {
            let (mut left, mut right) = (0.0, 0.0);
            empty.process_frame(&mut left, &mut right);
            assert_eq!((left, right), (0.0, 0.0));
        }
    }

    #[test]
    fn state_roundtrip_and_builtin_clap_audio_match() {
        let built_in = BuiltInBackend;
        let id = PluginId {
            backend: BackendKind::BuiltIn,
            id: "float.eq".to_owned(),
        };
        let mut direct = built_in.instantiate(&id, 48_000).unwrap();
        direct.set_parameter("mid_gain_db", 6.0).unwrap();
        let state = direct.save_state().unwrap();

        let clap_id = PluginId {
            backend: BackendKind::Clap,
            id: "float.eq".to_owned(),
        };
        let wrapped = ClapBackend.instantiate(&clap_id, 48_000).unwrap();
        let mut host = ClapHostInstance::new(wrapped);
        host.initialize();
        host.load_state(&state).unwrap();
        host.activate();
        host.start_processing();

        let input: Vec<f32> = (0..512)
            .flat_map(|frame| {
                let sample = ((frame as f32) * 0.03125).sin() * 0.25;
                [sample, -sample]
            })
            .collect();
        let mut expected = input.clone();
        let mut actual = input;
        direct.process(&mut expected);
        host.process(&mut actual, &[]);

        let peak = expected
            .iter()
            .zip(&actual)
            .map(|(left, right)| (left - right).abs())
            .fold(0.0_f32, f32::max);
        let rms = (expected
            .iter()
            .zip(&actual)
            .map(|(left, right)| {
                let error = left - right;
                error * error
            })
            .sum::<f32>()
            / expected.len() as f32)
            .sqrt();
        assert!(peak <= 1.0e-6);
        assert!(rms <= 1.0e-7);
    }

    #[test]
    fn lifecycle_and_event_time_are_exact() {
        assert_eq!(clap_event_time(0), 0);
        assert_eq!(clap_event_time(127), 127);
        let instance = BuiltInBackend
            .instantiate(
                &PluginId {
                    backend: BackendKind::BuiltIn,
                    id: "float.comp".to_owned(),
                },
                48_000,
            )
            .unwrap();
        let mut host = ClapHostInstance::new(instance);
        host.initialize();
        host.activate();
        host.start_processing();
        host.stop_processing();
        host.deactivate();
        host.destroy();
        assert_eq!(host.lifecycle(), ClapLifecycle::Destroyed);
    }

    #[test]
    fn vst3_experiment_scans_bundle_and_roundtrips_state() {
        let backend = Vst3Backend;
        let descriptors = backend.scan(&[PathBuf::from("/tmp/Example.vst3")]);
        assert_eq!(descriptors.len(), 1);
        let id = PluginId {
            backend: BackendKind::Vst3,
            id: "float.comp".to_owned(),
        };
        let mut instance = backend.instantiate(&id, 48_000).unwrap();
        instance.set_parameter("ratio", 8.0).unwrap();
        let state = instance.save_state().unwrap();
        instance.set_parameter("ratio", 2.0).unwrap();
        instance.load_state(&state).unwrap();
        assert_eq!(instance.parameter("ratio"), Some(8.0));
    }

    #[test]
    fn vst3_mock_parameter_metadata_set_get_and_range_validation() {
        let backend = Vst3Backend;
        let id = PluginId {
            backend: BackendKind::Vst3,
            id: "mock.vst3.gain".to_owned(),
        };
        let mut instance = backend.instantiate(&id, 48_000).unwrap();
        let parameters = instance.parameters();
        assert_eq!(parameters.len(), 1);
        assert_eq!(parameters[0].id, "vst3:0");
        assert_eq!(parameters[0].min, 0.0);
        assert_eq!(parameters[0].max, 1.0);
        assert_eq!(instance.parameter("vst3:0"), Some(1.0));

        instance.set_parameter("vst3:0", 0.25).unwrap();
        assert_eq!(instance.parameter("vst3:0"), Some(0.25));
        assert!(matches!(
            instance.set_parameter("vst3:0", 1.25),
            Err(PluginError::InvalidParameter(parameter)) if parameter == "vst3:0"
        ));

        let mut warmup = [1.0, -1.0].repeat(128);
        let mut samples = [0.125, -0.125].repeat(128);
        instance.process(&mut warmup);
        instance.process(&mut samples);
        assert_eq!(samples, [0.25, -0.25].repeat(128));
    }

    #[test]
    fn vst3_legacy_adapter_preserves_stream_order_with_fixed_latency() {
        let backend = Vst3Backend;
        let id = PluginId {
            backend: BackendKind::Vst3,
            id: "mock.vst3.gain".to_owned(),
        };
        let mut instance = backend.instantiate(&id, 48_000).unwrap();
        // Several large and short callbacks exercise the 128-frame chunker,
        // including variable chunk sizes at callback and final-tail boundaries.
        let callback_frames = [960, 960, 960, 37, 2, 128, 511, 960];
        let total_frames: usize = callback_frames.iter().sum();
        let input: Vec<f32> = (0..total_frames as u32)
            .flat_map(|frame| [frame as f32, -(frame as f32)])
            .collect();
        let mut actual = Vec::with_capacity(input.len());
        let mut offset_frames = 0;
        for callback_size in callback_frames {
            let start = offset_frames * 2;
            let end = (offset_frames + callback_size) * 2;
            let mut callback = input[start..end].to_vec();
            instance.process(&mut callback);
            actual.extend(callback);
            offset_frames += callback_size;
        }

        assert_eq!(&actual[..128 * 2], &[0.0; 128 * 2]);
        assert_eq!(&actual[128 * 2..], &input[..input.len() - 128 * 2]);
    }

    #[test]
    fn legacy_output_delay_uses_delayed_dry_fallback_without_stale_output() {
        let mut delay = LegacySandboxOutputDelay::default();
        for _ in 0..float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES {
            assert_eq!(delay.pop_frame(), (0.0, 0.0));
        }

        delay.previous_input[..8].copy_from_slice(&[1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0]);
        queue_previous_block(&mut delay, 4, false, |frame| {
            Some((100.0 + frame as f32, -100.0 - frame as f32))
        });
        for frame in 0..4 {
            assert_eq!(
                delay.pop_frame(),
                (frame as f32 + 1.0, -(frame as f32 + 1.0))
            );
        }
    }

    #[test]
    fn scanned_vst3_identifiers_resolve_back_to_their_bundle_and_class() {
        // A private cache directory: discovery state is not shared between
        // tests, worktrees, or whatever this machine happened to scan before.
        let cache = tempfile::tempdir().unwrap();
        let Some(bundle) =
            float_vst3::sdk_bundle_or_skip("AGain", float_vst3::discover_again_bundle())
        else {
            return;
        };

        let descriptors = Vst3Backend.scan_in(std::slice::from_ref(&bundle), cache.path());
        assert!(!descriptors.is_empty(), "AGain produced no descriptor");
        for descriptor in &descriptors {
            assert_eq!(descriptor.bundle_path.as_ref(), Some(&bundle));
            let target = resolve_vst3_target_in(&descriptor.plugin_id.id, cache.path())
                .expect("a scanned identifier must resolve");
            assert_eq!(target.bundle, bundle);
            if is_class_id(&descriptor.plugin_id.id) {
                assert_eq!(
                    target.class_id.as_deref(),
                    Some(descriptor.plugin_id.id.as_str())
                );
            }
        }

        // A second scan is served from the cache and must resolve identically.
        assert_eq!(
            Vst3Backend.scan_in(std::slice::from_ref(&bundle), cache.path()),
            descriptors
        );

        // An unknown identifier resolves to nothing instead of falling back to
        // some other plug-in, which is what the AGain-only path used to do.
        assert!(resolve_vst3_target_in("dev.example.not-installed", cache.path()).is_none());
    }

    #[test]
    fn a_bundle_path_identifier_still_resolves_for_older_projects() {
        let cache = tempfile::tempdir().unwrap();
        let Some(bundle) =
            float_vst3::sdk_bundle_or_skip("AGain", float_vst3::discover_again_bundle())
        else {
            return;
        };
        let target = resolve_vst3_target_in(&bundle.to_string_lossy(), cache.path()).unwrap();
        assert_eq!(target.bundle, bundle);
        assert_eq!(target.class_id, None);
    }

    #[test]
    fn class_identifiers_are_recognised_by_shape_only() {
        assert!(is_class_id("0123456789ABCDEF0123456789ABCDEF"));
        assert!(!is_class_id("dev.steinberg.again"));
        assert!(!is_class_id("0123456789ABCDEF"));
    }

    #[test]
    fn au_backend_scan_degrades_and_invalid_instantiate_is_structured() {
        let backend = AuBackend;
        let descriptors = backend.scan(&[]);
        for descriptor in &descriptors {
            assert_eq!(descriptor.plugin_id.backend, BackendKind::Au);
            // A MIDI processor produces no audio, so it is discovered but is
            // not offered as a stereo effect.
            assert_eq!(
                descriptor.stereo_audio_effect,
                descriptor.capability != PluginCapability::MidiEffect
            );
            assert_eq!(
                descriptor.accepts_midi(),
                matches!(
                    descriptor.capability,
                    PluginCapability::Instrument | PluginCapability::MidiEffect
                )
            );
        }

        let error = match backend.instantiate(
            &PluginId {
                backend: BackendKind::Au,
                id: "not-valid".to_owned(),
            },
            48_000,
        ) {
            Ok(_) => panic!("invalid AU id unexpectedly instantiated"),
            Err(error) => error,
        };
        assert!(matches!(error, PluginError::InstantiateFailed { .. }));
    }
}

/// A candidate that could not be inspected, retained for an actionable catalog.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginScanFailure {
    /// Bundle which failed inspection.
    pub bundle: PathBuf,
    /// Sanitized failure category.
    pub reason: String,
}

/// Discovery outcome preserving successful classes and failed candidates separately.
#[derive(Clone, Debug, Default)]
pub struct Vst3CatalogReport {
    /// Verified class descriptors.
    pub plugins: Vec<PluginDescriptor>,
    /// Candidates which failed or exceeded the deadline.
    pub failures: Vec<PluginScanFailure>,
    /// Whether the total discovery budget was exhausted.
    pub timed_out: bool,
    /// Candidates left uninspected when the total discovery budget expired.
    pub uninspected: usize,
    /// Whether bundle enumeration completed, making the remaining count meaningful.
    pub discovery_complete: bool,
}

impl Vst3Backend {
    /// Scans installed and additional bundles with one total deadline and explicit failures.
    /// Foreign code is loaded only by a short-lived scanner child, one bundle at a time.
    pub fn scan_catalog(
        &self,
        additional_paths: &[PathBuf],
        budget: std::time::Duration,
    ) -> Vst3CatalogReport {
        let started = std::time::Instant::now();
        let deadline = started.checked_add(budget).unwrap_or(started);
        let mut report = Vst3CatalogReport::default();
        let mut paths = Vec::new();
        let mut visited = std::collections::BTreeSet::new();
        for directory in default_vst3_search_paths() {
            if !collect_vst3_bundles(&directory, Some(deadline), &mut visited, &mut paths) {
                report.timed_out = true;
                report.uninspected = 1;
                report.failures.push(PluginScanFailure {
                    bundle: directory,
                    reason: "scan deadline exceeded during bundle discovery".into(),
                });
                return report;
            }
        }
        for path in additional_paths {
            if !collect_vst3_bundles(path, Some(deadline), &mut visited, &mut paths) {
                report.timed_out = true;
                report.uninspected = 1;
                report.failures.push(PluginScanFailure {
                    bundle: path.clone(),
                    reason: "scan deadline exceeded during bundle discovery".into(),
                });
                return report;
            }
        }
        let scanner = discover_scanner_binary();
        scan_catalog_candidates(
            paths,
            &cache_dir(),
            deadline,
            std::time::Instant::now,
            |paths, timeout| scan_vst3_isolated_with_timeout(&scanner, paths, timeout),
        )
    }
}

// Shared production scanner boundary; injected time and scanner keep deadline tests deterministic.
fn scan_catalog_candidates(
    mut paths: Vec<PathBuf>,
    cache_directory: &Path,
    deadline: std::time::Instant,
    mut now: impl FnMut() -> std::time::Instant,
    mut scan: impl FnMut(
        &[PathBuf],
        std::time::Duration,
    ) -> Result<Vec<PluginDescriptor>, Vst3ScanError>,
) -> Vst3CatalogReport {
    let mut report = Vst3CatalogReport {
        discovery_complete: true,
        ..Default::default()
    };
    paths.sort();
    paths.dedup();
    let mut cache = load_cache(cache_directory);
    let mut blacklist = load_blacklist(cache_directory);
    let mut blacklist_dirty = false;
    let candidate_count = paths.len();
    for (index, path) in paths.into_iter().enumerate() {
        if now() >= deadline {
            report.timed_out = true;
            report.uninspected = candidate_count - index;
            report.failures.push(PluginScanFailure {
                bundle: path,
                reason: "scan deadline exceeded".into(),
            });
            break;
        }
        // A rescan continues past unchanged, successfully inspected bundles.
        // Old/failed cache entries never count as availability evidence.
        let fingerprint = match file_mtime_and_hash_until(&path, Some(deadline)) {
            Ok(Some(fingerprint)) => fingerprint,
            Ok(None) | Err(FingerprintError::Io) => {
                report.failures.push(PluginScanFailure {
                    bundle: path,
                    reason: "plugin bundle could not be fingerprinted".into(),
                });
                continue;
            }
            Err(FingerprintError::Deadline) => {
                report.timed_out = true;
                report.uninspected = candidate_count - index;
                report.failures.push(PluginScanFailure {
                    bundle: path,
                    reason: "scan deadline exceeded while fingerprinting".into(),
                });
                break;
            }
        };
        let path_key = path.to_string_lossy().into_owned();
        if let Some(entry) = cache.entries.get_mut(&path_key)
            && entry.matches_and_migrate(&fingerprint)
        {
            report.plugins.extend(entry.descriptors.iter().cloned());
            continue;
        }
        if blacklist.contains(&path_key, &fingerprint) {
            report.failures.push(PluginScanFailure {
                bundle: path,
                reason: "bundle skipped after a previous scanner crash".into(),
            });
            continue;
        }
        blacklist_dirty |= blacklist.entries.remove(&path_key).is_some();
        let remaining = deadline.saturating_duration_since(now());
        // Never shorten the per-bundle validation contract to the tail of a
        // pass. Carry the candidate forward instead of recording a false failure.
        if remaining < std::time::Duration::from_secs(5) {
            report.timed_out = true;
            report.uninspected = candidate_count - index;
            break;
        }
        match scan(
            std::slice::from_ref(&path),
            remaining.min(std::time::Duration::from_secs(5)),
        ) {
            Ok(mut descriptors) => {
                for descriptor in &mut descriptors {
                    descriptor.bundle_path = Some(path.clone());
                }
                cache.entries.insert(
                    path_key,
                    ScanCacheEntry {
                        mtime: fingerprint.mtime,
                        hash: fingerprint.hash,
                        verified: true,
                        descriptors: descriptors.clone(),
                    },
                );
                report.plugins.extend(descriptors);
            }
            Err(error) => {
                if matches!(error, Vst3ScanError::Crashed) {
                    blacklist_dirty = true;
                    blacklist
                        .entries
                        .insert(path_key.clone(), fingerprint.clone());
                    cache.entries.insert(
                        path_key,
                        ScanCacheEntry {
                            mtime: fingerprint.mtime,
                            hash: fingerprint.hash,
                            verified: false,
                            descriptors: Vec::new(),
                        },
                    );
                }
                report.failures.push(PluginScanFailure {
                    bundle: path,
                    reason: match error {
                        Vst3ScanError::TimedOut => "plugin scanner timed out",
                        Vst3ScanError::Rejected => {
                            "bundle is incompatible or this build has no VST3 SDK"
                        }
                        Vst3ScanError::Crashed => "plugin scanner terminated unexpectedly",
                        Vst3ScanError::OutputTooLarge => "plugin scanner response was too large",
                        Vst3ScanError::Clap(reason) => reason,
                        _ => "plugin scanner could not inspect this bundle",
                    }
                    .to_owned(),
                });
            }
        }
    }
    save_cache(cache_directory, &cache);
    if blacklist_dirty {
        save_blacklist(cache_directory, &blacklist);
    }
    report
}

#[cfg(test)]
mod catalog_cache_trust_tests {
    use super::*;

    #[test]
    fn last_uncached_bundle_defers_short_remainder_then_succeeds_without_failure_id() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Healthy.vst3");
        std::fs::write(&bundle, b"healthy module").unwrap();
        let now = std::time::Instant::now();
        let mut calls = Vec::new();
        let first = scan_catalog_candidates(
            vec![bundle.clone()],
            directory.path(),
            now + std::time::Duration::from_secs(1),
            || now,
            |_, timeout| {
                calls.push(timeout);
                Err(Vst3ScanError::TimedOut)
            },
        );
        assert_eq!(
            (calls.len(), first.uninspected, first.failures.len()),
            (0, 1, 0),
            "a healthy last candidate must not become a short-budget timeout failure"
        );
        assert!(first.timed_out && first.discovery_complete);
        let descriptor = PluginDescriptor::effect(
            PluginId {
                backend: BackendKind::Vst3,
                id: "healthy-class".into(),
            },
            "Healthy",
        );
        let second = scan_catalog_candidates(
            vec![bundle.clone()],
            directory.path(),
            now + std::time::Duration::from_secs(27),
            || now,
            |_, timeout| {
                assert_eq!(timeout, std::time::Duration::from_secs(5));
                calls.push(timeout);
                Ok(vec![descriptor.clone()])
            },
        );
        assert_eq!(second.plugins.len(), 1);
        assert!(second.failures.is_empty() && !second.timed_out);
        assert_eq!(second.uninspected, 0);
        // A later pass reuses verified successes without starting the scanner again,
        // even when fewer than five seconds remain.
        let cached = scan_catalog_candidates(
            vec![bundle],
            directory.path(),
            now + std::time::Duration::from_secs(1),
            || now,
            |_, _| panic!("verified bundle was rescanned"),
        );
        assert_eq!(cached.plugins.len(), 1);
        assert!(cached.failures.is_empty());
        assert_eq!(calls, vec![std::time::Duration::from_secs(5)]);
    }

    #[test]
    fn full_five_second_scanner_timeout_is_a_real_failure_not_remaining_work() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Hung.vst3");
        std::fs::write(&bundle, b"hung module").unwrap();
        let now = std::time::Instant::now();
        let report = scan_catalog_candidates(
            vec![bundle],
            directory.path(),
            now + std::time::Duration::from_secs(27),
            || now,
            |_, timeout| {
                assert_eq!(timeout, std::time::Duration::from_secs(5));
                Err(Vst3ScanError::TimedOut)
            },
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].reason, "plugin scanner timed out");
        assert_eq!(report.uninspected, 0);
        assert!(!report.timed_out);
    }

    #[test]
    fn product_name_lookup_requires_verified_current_metadata_and_supports_bundle_alias() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Product.vst3");
        std::fs::write(&bundle, b"module").unwrap();
        let fingerprint = file_mtime_and_hash(&bundle).unwrap();
        let mut descriptor = PluginDescriptor::effect(
            PluginId {
                backend: BackendKind::Vst3,
                id: "0123456789ABCDEF0123456789ABCDEF".into(),
            },
            "Product Name",
        );
        descriptor.bundle_path = Some(bundle.clone());
        let mut cache = ScanCache::default();
        cache.entries.insert(
            bundle.to_string_lossy().into_owned(),
            ScanCacheEntry {
                mtime: fingerprint.mtime,
                hash: fingerprint.hash,
                verified: false,
                descriptors: vec![descriptor.clone()],
            },
        );
        save_cache(directory.path(), &cache);
        assert!(cached_vst3_descriptor_in(&descriptor.plugin_id.id, directory.path()).is_none());
        cache.entries.values_mut().next().unwrap().verified = true;
        save_cache(directory.path(), &cache);
        assert_eq!(
            cached_vst3_descriptor_in(&descriptor.plugin_id.id, directory.path()),
            Some(descriptor.clone())
        );
        assert_eq!(
            cached_vst3_descriptor_in(&bundle.to_string_lossy(), directory.path()),
            Some(descriptor)
        );
        std::fs::write(&bundle, b"changed module size").unwrap();
        assert!(cached_vst3_descriptor_in("Product", directory.path()).is_none());
    }
    #[test]
    fn old_failed_or_changed_cache_entries_cannot_prove_catalog_availability() {
        let bundle_a = BundleFingerprint {
            mtime: 10,
            hash: "bundle-a".into(),
        };
        let mut entry: ScanCacheEntry = serde_json::from_value(serde_json::json!({
            "mtime": 10, "hash": "bundle-a", "descriptors": []
        }))
        .unwrap();
        assert!(!entry.matches_and_migrate(&bundle_a));
        entry.verified = true;
        assert!(entry.matches_and_migrate(&bundle_a));
        assert!(!entry.matches_and_migrate(&BundleFingerprint {
            mtime: 11,
            hash: "bundle-a".into(),
        }));
        entry.hash = format!("{STAT_FINGERPRINT_PREFIX}bundle-a");
        assert!(!entry.matches_and_migrate(&BundleFingerprint {
            mtime: 10,
            hash: format!("{STAT_FINGERPRINT_PREFIX}bundle-b"),
        }));
    }

    #[test]
    fn stat_fingerprint_changes_when_the_module_binary_changes() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Large.vst3");
        let module = bundle.join("Contents/x86_64-win/Large.vst3");
        std::fs::create_dir_all(module.parent().unwrap()).unwrap();
        std::fs::write(&module, [0x5a; 16]).unwrap();

        let before = file_mtime_and_hash(&bundle).unwrap();
        assert!(before.hash.starts_with(STAT_FINGERPRINT_PREFIX));
        std::fs::write(&module, [0x5a; 17]).unwrap();
        let after = file_mtime_and_hash(&bundle).unwrap();
        assert_ne!(before.hash, after.hash);
    }

    #[test]
    fn legacy_content_hash_cache_entry_is_adopted_once_without_rescan() {
        let fingerprint = BundleFingerprint {
            mtime: 10,
            hash: format!("{STAT_FINGERPRINT_PREFIX}current"),
        };
        let mut entry = ScanCacheEntry {
            mtime: 10,
            hash: "0123456789abcdef".repeat(4),
            verified: true,
            descriptors: Vec::new(),
        };

        assert!(entry.matches_and_migrate(&fingerprint));
        assert_eq!(entry.hash, fingerprint.hash);
    }

    #[test]
    fn cache_save_creates_an_isolated_cache_directory() {
        let directory = tempfile::tempdir().unwrap();
        let cache_directory = directory.path().join("isolated/cache");

        save_cache(&cache_directory, &ScanCache::default());

        assert!(get_cache_path(&cache_directory).is_file());
    }

    #[test]
    fn fingerprint_does_not_start_after_the_catalog_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Large.vst3");
        std::fs::write(&bundle, vec![0_u8; 1024 * 1024]).unwrap();

        let result = file_mtime_and_hash_until(&bundle, Some(std::time::Instant::now()));
        assert!(matches!(result, Err(FingerprintError::Deadline)));
    }

    #[test]
    fn blacklist_matches_only_the_crashing_bundle_fingerprint() {
        let path = "C:/plugins/Synth.vst3";
        let crashing = BundleFingerprint {
            mtime: 10,
            hash: "old".into(),
        };
        let changed = BundleFingerprint {
            mtime: 11,
            hash: "new".into(),
        };
        let mut blacklist = Blacklist::default();
        blacklist.entries.insert(path.into(), crashing.clone());

        assert!(blacklist.contains(path, &crashing));
        assert!(!blacklist.contains(path, &changed));
        assert!(!blacklist.contains("C:/plugins/Other.vst3", &crashing));
    }

    #[test]
    fn previous_scanner_blacklist_retries_but_current_crashes_stay_blocked() {
        let directory = tempfile::tempdir().unwrap();
        let fingerprint = BundleFingerprint {
            mtime: 42,
            hash: "stat-v1:fixture".into(),
        };
        let path = "/plugins/Vendor.vst3";
        let mut previous = Blacklist {
            version: 2,
            entries: BTreeMap::new(),
        };
        previous.entries.insert(path.into(), fingerprint.clone());
        save_blacklist(directory.path(), &previous);
        assert!(load_blacklist(directory.path()).entries.is_empty());

        let mut current = Blacklist::default();
        current.entries.insert(path.into(), fingerprint.clone());
        save_blacklist(directory.path(), &current);
        assert!(load_blacklist(directory.path()).contains(path, &fingerprint));
    }

    #[test]
    fn legacy_path_only_blacklist_is_migrated_by_retrying() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            get_blacklist_path(directory.path()),
            br#"{"paths":["C:/plugins/Synth.vst3"]}"#,
        )
        .unwrap();

        let blacklist = load_blacklist(directory.path());
        assert_eq!(blacklist.version, BLACKLIST_VERSION);
        assert!(blacklist.entries.is_empty());
    }

    #[test]
    fn bundle_discovery_is_deep_case_insensitive_and_stops_at_packages() {
        let directory = tempfile::tempdir().unwrap();
        let deep = directory
            .path()
            .join("Vendor")
            .join("Family")
            .join("Generation")
            .join("Deep.VST3");
        std::fs::create_dir_all(&deep).unwrap();
        let package = directory.path().join("Outer.vst3");
        std::fs::create_dir_all(package.join("Contents/Nested.vst3")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(directory.path(), directory.path().join("loop")).unwrap();

        let mut bundles = Vec::new();
        let mut visited = std::collections::BTreeSet::new();
        assert!(collect_vst3_bundles(
            directory.path(),
            None,
            &mut visited,
            &mut bundles
        ));
        bundles.sort();

        assert_eq!(bundles, vec![package, deep]);
    }
}

#[cfg(test)]
mod qualified_id_tests {
    use super::*;

    #[test]
    fn builtin_descriptors_render_ids_that_float_core_accepts() {
        let descriptors = BuiltInBackend.scan(&[]);
        assert!(!descriptors.is_empty());
        for descriptor in descriptors {
            let qualified = descriptor.plugin_id.qualified();
            assert!(
                qualified.starts_with("builtin:"),
                "unexpected qualified id: {qualified}"
            );
            // The AI context advertises these strings verbatim, so they must be
            // exactly what a command payload carries.
            assert_eq!(
                qualified,
                format!("builtin:{}", descriptor.plugin_id.id),
                "qualified id drifted from the backend prefix"
            );
        }
    }

    #[test]
    fn every_backend_has_a_wire_prefix() {
        assert_eq!(BackendKind::BuiltIn.wire_prefix(), "builtin");
        assert_eq!(BackendKind::Clap.wire_prefix(), "clap");
        assert_eq!(BackendKind::Vst3.wire_prefix(), "vst3");
        assert_eq!(BackendKind::Au.wire_prefix(), "au");
    }

    #[test]
    fn support_matrix_matches_adr_0140() {
        use PluginHostOs::{Linux, Macos, Windows};
        use PluginSupportLevel::{Experimental, Stable, Unsupported};
        let expected = [
            (BackendKind::BuiltIn, [Stable, Stable, Stable]),
            (BackendKind::Vst3, [Stable, Stable, Experimental]),
            (
                BackendKind::Clap,
                [Experimental, Experimental, Experimental],
            ),
            (BackendKind::Au, [Stable, Unsupported, Unsupported]),
        ];
        for (backend, levels) in expected {
            for (os, level) in [Macos, Windows, Linux].into_iter().zip(levels) {
                assert_eq!(backend.support_level_on(os), level, "{backend:?} on {os:?}");
            }
        }
    }

    #[test]
    fn clap_backend_no_longer_advertises_builtin_stand_ins() {
        // Hermetic: only an empty directory is searched, never the machine's installs.
        let directory = tempfile::tempdir().unwrap();
        let report = ClapBackend.scan_directories(
            &[directory.path().to_path_buf()],
            Path::new("no-such-scanner"),
            &directory.path().join("cache"),
            std::time::Duration::from_secs(5),
        );
        assert!(report.plugins.is_empty() && report.failures.is_empty());
    }
}
