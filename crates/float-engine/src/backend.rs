//! v3 §5.1 backend-neutral output contracts.

mod cpal_backend;
mod null_backend;

pub use cpal_backend::{CpalBackend, CpalInputStream, CpalOutputStream};
pub use null_backend::{NullBackend, NullInputStream, NullOutputStream};

use std::fmt;

use crate::CallbackTimingSummary;
use thiserror::Error;

/// v3.2 §12 backend sample format exposed without leaking CPAL types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioSampleFormat {
    /// 8-bit signed PCM.
    I8,
    /// 16-bit signed PCM.
    I16,
    /// 24-bit signed PCM.
    I24,
    /// 32-bit signed PCM.
    I32,
    /// 64-bit signed PCM.
    I64,
    /// 8-bit unsigned PCM.
    U8,
    /// 16-bit unsigned PCM.
    U16,
    /// 24-bit unsigned PCM.
    U24,
    /// 32-bit unsigned PCM.
    U32,
    /// 64-bit unsigned PCM.
    U64,
    /// 32-bit floating-point PCM.
    F32,
    /// 64-bit floating-point PCM.
    F64,
}

/// v3.2 §12 supported callback-buffer range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SupportedBufferSize {
    /// Backend reports an inclusive frame range.
    Range {
        /// Minimum frames per callback.
        min: u32,
        /// Maximum frames per callback.
        max: u32,
    },
    /// Backend cannot query callback-buffer bounds.
    Unknown,
}

/// v3.2 §12 tri-state capability result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CapabilitySupport {
    /// Backend explicitly supports the mode.
    Supported,
    /// Backend explicitly rejects the mode.
    Unsupported,
    /// The adapter API cannot determine the mode.
    Unknown,
}

/// v3 §5.1 stable device description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Backend-stable device identifier where available.
    pub id: String,
    /// User-visible device name.
    pub name: String,
    /// Whether this was the default output when enumerated.
    pub is_default_output: bool,
    /// Maximum reported output channels, or None when unavailable.
    pub max_output_channels: Option<u16>,
}

/// v3.2 §12 structured backend/device capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendCapabilities {
    /// Device represented by this query.
    pub device: DeviceInfo,
    /// Output sample formats reported by the backend.
    pub sample_formats: Vec<AudioSampleFormat>,
    /// Distinct callback-buffer ranges reported by stream configurations.
    pub buffer_sizes: Vec<SupportedBufferSize>,
    /// Default output sample rate, if queryable.
    pub default_sample_rate: Option<u32>,
    /// Exclusive-mode availability.
    pub exclusive_mode: CapabilitySupport,
    /// Shared-mode availability.
    pub shared_mode: CapabilitySupport,
    /// Whether RT scheduling promotion can be guaranteed before opening.
    pub realtime_priority: CapabilitySupport,
}

/// v3 §5.1 output stream request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamRequest {
    /// Optional stable device ID; `None` selects the current default.
    pub device_id: Option<String>,
    /// Requested timeline/device sample rate.
    pub sample_rate: u32,
    /// Requested output channels.
    pub channels: u16,
    /// Physical channel assignment for the stereo master.
    pub master_output: crate::MasterOutputMapping,
    /// Requested callback size in frames.
    pub block_size: u32,
    /// Preferred sample format; `None` chooses a backend-supported format.
    pub sample_format: Option<AudioSampleFormat>,
    /// Largest callback frame count accepted without allocating in RT.
    pub max_callback_frames: usize,
}

impl StreamRequest {
    /// Creates a stereo request with a fixed Phase 0 callback size.
    pub fn stereo(sample_rate: u32, block_size: u32) -> Self {
        Self {
            device_id: None,
            sample_rate,
            channels: 2,
            master_output: crate::MasterOutputMapping::default(),
            block_size,
            sample_format: None,
            max_callback_frames: usize::try_from(block_size).unwrap_or(usize::MAX),
        }
    }
}

/// v3 §5.1 backend lifecycle and failure notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendEvent {
    /// An output device appeared.
    DeviceAdded(DeviceInfo),
    /// A previously enumerated output device disappeared.
    DeviceRemoved {
        /// Stable ID of the removed device.
        device_id: String,
    },
    /// The host default output changed.
    DefaultOutputChanged {
        /// New default ID, or `None` when no default remains.
        device_id: Option<String>,
    },
    /// The active stream reported a categorized runtime failure.
    StreamError {
        /// Stable error category.
        kind: AudioErrorKind,
        /// Backend-provided detail captured outside the data callback when available.
        message: String,
    },
    /// A callback exceeded the preallocated conversion buffer and was silenced.
    CallbackBufferTooLarge {
        /// Configured frame capacity.
        maximum_frames: usize,
    },
    /// Backend-native callback interval statistics gathered without RT allocation.
    CallbackTiming(CallbackTimingSummary),
    /// Input samples were dropped because the preallocated capture ring was full.
    InputOverflow {
        /// Number of interleaved samples dropped since the previous notification.
        dropped_samples: u64,
    },
}

/// v3 §5.1 stable backend error category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioErrorKind {
    /// No usable input device exists.
    NoInputDevice,
    /// No usable output device exists.
    NoOutputDevice,
    /// Requested device disappeared or is invalid.
    DeviceUnavailable,
    /// Operating-system permission was denied.
    PermissionDenied,
    /// Device is temporarily busy.
    DeviceBusy,
    /// Requested stream format/rate/layout is unsupported.
    UnsupportedConfiguration,
    /// Audio host is unavailable.
    HostUnavailable,
    /// RT scheduling promotion was denied.
    RealtimePriorityDenied,
    /// Buffer underrun or overrun.
    Xrun,
    /// Stream became invalid and must be rebuilt.
    StreamInvalidated,
    /// Backend-specific unclassified failure.
    Backend,
}

impl fmt::Display for AudioErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

/// v3 §5.1 structured backend operation error.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{kind}: {message}")]
pub struct AudioError {
    /// Stable error category.
    pub kind: AudioErrorKind,
    /// Human-readable backend detail.
    pub message: String,
}

impl AudioError {
    pub(crate) fn new(kind: AudioErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// RT output callback receiving interleaved normalized f32 samples.
pub type RtCallback = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

/// RT input callback receiving normalized interleaved f32 samples.
pub type RtInputCallback = Box<dyn FnMut(&[f32]) + Send + 'static>;

/// RT input callback with backend capture-frame and timestamp observations.
pub type RtInputMetadataCallback = Box<dyn FnMut(&[f32], u64, Option<u64>) + Send + 'static>;

/// Stable input device description.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InputDeviceInfo {
    /// Backend-stable device identifier where available.
    pub id: String,
    /// User-visible device name.
    pub name: String,
    /// Whether this was the default input when enumerated.
    pub is_default: bool,
}

/// Input stream request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputStreamRequest {
    /// Optional stable device ID; `None` selects the current default.
    pub device_id: Option<String>,
    /// Capture sample rate.
    pub sample_rate: u32,
    /// Capture channel count.
    pub channels: u16,
    /// Requested callback size in frames.
    pub block_size: u32,
}

/// Opened input stream without backend-specific types.
pub trait AudioInputStream {
    /// Starts input delivery.
    fn start(&self) -> Result<(), AudioError>;
    /// Stops input delivery.
    fn stop(&self) -> Result<(), AudioError>;
    /// Returns accumulated runtime events.
    fn poll_events(&mut self) -> Vec<BackendEvent>;
}

/// Backend-neutral audio input adapter.
pub trait AudioInputAdapter {
    /// Backend-specific opened input stream.
    type InputStream: AudioInputStream;

    /// Enumerates current input devices.
    fn enumerate_input_devices(&mut self) -> Result<Vec<InputDeviceInfo>, AudioError>;
    /// Opens an input stream whose callback must remain allocation- and lock-free.
    fn open_input(
        &mut self,
        request: InputStreamRequest,
        callback: RtInputCallback,
    ) -> Result<Self::InputStream, AudioError>;

    /// Opens input with a capture-frame watermark and optional monotonic timestamp.
    fn open_input_with_metadata(
        &mut self,
        request: InputStreamRequest,
        mut callback: RtInputMetadataCallback,
    ) -> Result<Self::InputStream, AudioError> {
        let channels = u64::from(request.channels.max(1));
        let mut frame = 0_u64;
        self.open_input(
            request,
            Box::new(move |samples| {
                let frames = samples.len() as u64 / channels;
                callback(samples, frame, None);
                frame = frame.saturating_add(frames);
            }),
        )
    }
}

/// v3 §5.1 opened output stream without backend-specific types.
pub trait AudioOutputStream {
    /// Starts callback delivery.
    fn start(&self) -> Result<(), AudioError>;
    /// Stops or pauses callback delivery.
    fn stop(&self) -> Result<(), AudioError>;
    /// Returns structured runtime events accumulated by the stream.
    fn poll_events(&mut self) -> Vec<BackendEvent>;
    /// Most recent frame count actually delivered by the host callback.
    ///
    /// Hosts may round or change a requested fixed buffer. `None` means the
    /// adapter has not observed a callback or does not expose this measurement.
    fn actual_callback_frames(&self) -> Option<u32> {
        None
    }
}

/// v3 §5.1 backend adapter. CPAL is confined to `cpal_backend`.
pub trait AudioBackendAdapter {
    /// Backend-specific opened stream type.
    type Stream: AudioOutputStream;

    /// Enumerates current output devices or returns a categorized host/permission failure.
    fn enumerate_devices(&mut self) -> Result<Vec<DeviceInfo>, AudioError>;
    /// Queries v3.2 §12 capabilities for one device or the default output.
    fn query_capabilities(
        &mut self,
        device_id: Option<&str>,
    ) -> Result<BackendCapabilities, AudioError>;
    /// Opens one output stream with an allocation-free RT callback contract.
    fn open_output(
        &mut self,
        request: StreamRequest,
        callback: RtCallback,
    ) -> Result<Self::Stream, AudioError>;
    /// Polls device hotplug and default-device changes.
    fn poll_events(&mut self) -> Result<Vec<BackendEvent>, AudioError>;
}
