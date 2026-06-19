//! Backend-neutral plug-in instances plus BuiltIn and minimal CLAP hosting.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use float_dsp::{
    COMPRESSOR_PARAMETERS, Compressor, EQ_PARAMETERS, ParameterMetadata, StereoProcessor,
    ThreeBandEq,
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

/// One discoverable stereo audio effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginDescriptor {
    /// Stable backend-qualified identifier.
    pub plugin_id: PluginId,
    /// User-visible name.
    pub name: String,
    /// Whether the effect has stereo input and output.
    pub stereo_audio_effect: bool,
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
    /// Scanner returned malformed IPC data.
    #[error("VST3 scanner returned malformed JSON: {0}")]
    Protocol(#[from] serde_json::Error),
}

/// Runs bundle discovery in a separate scanner process using JSON stdin/stdout IPC.
pub fn scan_vst3_isolated(
    scanner_executable: &std::path::Path,
    paths: &[PathBuf],
) -> Result<Vec<PluginDescriptor>, Vst3ScanError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[derive(Serialize)]
    struct Request<'a> {
        paths: &'a [PathBuf],
    }
    #[derive(Deserialize)]
    struct Response {
        plugins: Vec<ScannerPlugin>,
    }
    #[derive(Deserialize)]
    struct ScannerPlugin {
        id: String,
        name: String,
    }

    let mut child = Command::new(scanner_executable)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .expect("piped scanner stdin")
        .write_all(&serde_json::to_vec(&Request { paths })?)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(Vst3ScanError::Crashed);
    }
    let response: Response = serde_json::from_slice(&output.stdout)?;
    Ok(response
        .plugins
        .into_iter()
        .map(|plugin| PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::Vst3,
                id: plugin.id,
            },
            name: plugin.name,
            stereo_audio_effect: true,
        })
        .collect())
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

/// Lock-free processor handle stored directly in the compiled audio graph.
///
/// Parameters and signal history use atomics because the graph is published as
/// shared immutable data while exactly one audio callback mutates DSP history.
pub enum RtPluginProcessor {
    /// Float three-band equalizer.
    Eq(RtThreeBandEq),
    /// Float feed-forward compressor.
    Compressor(RtCompressor),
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
        let processor = match id {
            "float.eq" => Self::Eq(RtThreeBandEq::new(sample_rate)),
            "float.comp" => Self::Compressor(RtCompressor::new(sample_rate)),
            "test.latency" => Self::Delay(RtDelay::new(latency_samples)),
            _ => return Err(PluginError::NotFound(id.to_owned())),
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
        let state: SavedState =
            serde_json::from_slice(state).map_err(|_| PluginError::InvalidState)?;
        if state.kind != id {
            return Err(PluginError::InvalidState);
        }
        Self::builtin(id, sample_rate, &state.parameters, latency_samples)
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
            Self::Delay(_) => false,
        }
    }

    /// Processes one stereo frame in place without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        match self {
            Self::Eq(processor) => processor.process_frame(left, right),
            Self::Compressor(processor) => processor.process_frame(left, right),
            Self::Delay(processor) => processor.process_frame(left, right),
        }
    }
}

/// RT-safe three-band equalizer.
pub struct RtThreeBandEq {
    low_gain_db: AtomicU64,
    mid_gain_db: AtomicU64,
    mid_frequency_hz: AtomicU64,
    high_gain_db: AtomicU64,
    low_coefficient: AtomicU32,
    high_coefficient: AtomicU32,
    low_state: [AtomicU32; 2],
    high_state: [AtomicU32; 2],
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
            low_coefficient: AtomicU32::new(one_pole_coefficient(sample_rate, 180.0).to_bits()),
            high_coefficient: AtomicU32::new(one_pole_coefficient(sample_rate, 1_000.0).to_bits()),
            low_state: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            high_state: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            sample_rate,
        }
    }

    fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match id {
            "low_gain_db" if (-18.0..=18.0).contains(&value) => {
                self.low_gain_db.store(value.to_bits(), Ordering::Release);
            }
            "mid_gain_db" if (-18.0..=18.0).contains(&value) => {
                self.mid_gain_db.store(value.to_bits(), Ordering::Release);
            }
            "mid_frequency_hz" if (120.0..=8_000.0).contains(&value) => {
                self.mid_frequency_hz
                    .store(value.to_bits(), Ordering::Release);
                self.high_coefficient.store(
                    one_pole_coefficient(self.sample_rate, value).to_bits(),
                    Ordering::Release,
                );
            }
            "high_gain_db" if (-18.0..=18.0).contains(&value) => {
                self.high_gain_db.store(value.to_bits(), Ordering::Release);
            }
            _ => return false,
        }
        true
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let low_gain = db_to_linear(f64::from_bits(self.low_gain_db.load(Ordering::Acquire)));
        let mid_gain = db_to_linear(f64::from_bits(self.mid_gain_db.load(Ordering::Acquire)));
        let high_gain = db_to_linear(f64::from_bits(self.high_gain_db.load(Ordering::Acquire)));
        let low_coefficient = f32::from_bits(self.low_coefficient.load(Ordering::Acquire));
        let high_coefficient = f32::from_bits(self.high_coefficient.load(Ordering::Acquire));
        for (channel, sample) in [left, right].into_iter().enumerate() {
            let input = *sample;
            let low = process_atomic_one_pole(&self.low_state[channel], low_coefficient, input);
            let below_high =
                process_atomic_one_pole(&self.high_state[channel], high_coefficient, input);
            *sample =
                low * low_gain + (below_high - low) * mid_gain + (input - below_high) * high_gain;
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
}

impl RtCompressor {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            threshold_db: AtomicU64::new((-18.0_f64).to_bits()),
            ratio: AtomicU64::new(4.0_f64.to_bits()),
            attack_ms: AtomicU64::new(10.0_f64.to_bits()),
            release_ms: AtomicU64::new(100.0_f64.to_bits()),
            makeup_gain_db: AtomicU64::new(0.0_f64.to_bits()),
            envelope: AtomicU64::new(0.0_f64.to_bits()),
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
        let envelope = coefficient * previous + (1.0 - coefficient) * detector;
        self.envelope.store(envelope.to_bits(), Ordering::Relaxed);
        let threshold_db = f64::from_bits(self.threshold_db.load(Ordering::Acquire));
        let ratio = f64::from_bits(self.ratio.load(Ordering::Acquire));
        let level_db = 20.0 * envelope.max(1.0e-12).log10();
        let reduction_db = if level_db > threshold_db {
            (threshold_db + (level_db - threshold_db) / ratio) - level_db
        } else {
            0.0
        };
        let makeup_gain_db = f64::from_bits(self.makeup_gain_db.load(Ordering::Acquire));
        let gain = db_to_linear(reduction_db) * db_to_linear(makeup_gain_db);
        *left *= gain;
        *right *= gain;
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
}

fn one_pole_coefficient(sample_rate: f64, frequency: f64) -> f32 {
    (-2.0 * std::f64::consts::PI * frequency / sample_rate).exp() as f32
}

fn process_atomic_one_pole(state: &AtomicU32, coefficient: f32, input: f32) -> f32 {
    let previous = f32::from_bits(state.load(Ordering::Relaxed));
    let output = (1.0 - coefficient) * input + coefficient * previous;
    state.store(output.to_bits(), Ordering::Relaxed);
    output
}

fn db_to_linear(db: f64) -> f32 {
    10.0_f64.powf(db / 20.0) as f32
}

fn time_coefficient(sample_rate: f64, milliseconds: f64) -> f64 {
    (-1.0 / (sample_rate * milliseconds * 0.001)).exp()
}

/// Built-in EQ and compressor backend.
#[derive(Default)]
pub struct BuiltInBackend;

impl PluginBackend for BuiltInBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::BuiltIn
    }

    fn scan(&self, _paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        ["float.eq", "float.comp"]
            .into_iter()
            .map(|id| PluginDescriptor {
                plugin_id: PluginId {
                    backend: BackendKind::BuiltIn,
                    id: id.to_owned(),
                },
                name: if id == "float.eq" {
                    "Float EQ"
                } else {
                    "Float Compressor"
                }
                .to_owned(),
                stereo_audio_effect: true,
            })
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
            _ => Err(PluginError::NotFound(id.id.clone())),
        }
    }
}

enum DspCore {
    Eq(ThreeBandEq),
    Compressor(Compressor),
}

struct DspInstance {
    kind: &'static str,
    core: DspCore,
}

impl DspInstance {
    fn eq(sample_rate: u32) -> Self {
        Self {
            kind: "float.eq",
            core: DspCore::Eq(ThreeBandEq::new(sample_rate)),
        }
    }

    fn compressor(sample_rate: u32) -> Self {
        Self {
            kind: "float.comp",
            core: DspCore::Compressor(Compressor::new(sample_rate)),
        }
    }

    fn core(&self) -> &dyn StereoProcessor {
        match &self.core {
            DspCore::Eq(value) => value,
            DspCore::Compressor(value) => value,
        }
    }

    fn core_mut(&mut self) -> &mut dyn StereoProcessor {
        match &mut self.core {
            DspCore::Eq(value) => value,
            DspCore::Compressor(value) => value,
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
        0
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

/// Backend exposing the same DSP through Float's minimal CLAP wrapper.
#[derive(Default)]
pub struct ClapBackend;

impl PluginBackend for ClapBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Clap
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        if paths.is_empty() {
            return Vec::new();
        }
        ["float.eq", "float.comp"]
            .into_iter()
            .map(|id| PluginDescriptor {
                plugin_id: PluginId {
                    backend: BackendKind::Clap,
                    id: id.to_owned(),
                },
                name: format!(
                    "{} CLAP",
                    if id == "float.eq" {
                        "Float EQ"
                    } else {
                        "Float Compressor"
                    }
                ),
                stereo_audio_effect: true,
            })
            .collect()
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

/// Non-SDK VST3 feasibility stand-in retained for deterministic Phase 3 tests.
///
/// This does not load a VST3 component factory. It recognizes bundle paths and
/// provides Float DSP for tests; SDK-backed runtime work is deferred by ADR-0013.
#[derive(Default)]
pub struct Vst3ExperimentalBackend;

impl PluginBackend for Vst3ExperimentalBackend {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Vst3
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginDescriptor> {
        paths
            .iter()
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "vst3")
            })
            .map(|path| {
                let id = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("unknown")
                    .to_owned();
                PluginDescriptor {
                    plugin_id: PluginId {
                        backend: BackendKind::Vst3,
                        id: id.clone(),
                    },
                    name: format!("{id} (non-SDK VST3 feasibility stand-in)"),
                    stereo_audio_effect: true,
                }
            })
            .collect()
    }

    fn instantiate(
        &self,
        id: &PluginId,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if id.backend != BackendKind::Vst3 {
            return Err(PluginError::NotFound(id.id.clone()));
        }
        match id.id.as_str() {
            "float.eq" => Ok(Box::new(DspInstance::eq(sample_rate))),
            "float.comp" => Ok(Box::new(DspInstance::compressor(sample_rate))),
            _ => Err(PluginError::NotFound(id.id.clone())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let backend = Vst3ExperimentalBackend;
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
}
