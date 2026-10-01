//! CPAL 0.18.x implementation isolated behind `AudioBackendAdapter`.

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::{
    AudioBackendAdapter, AudioError, AudioErrorKind, AudioInputAdapter, AudioInputStream,
    AudioOutputStream, AudioSampleFormat, BackendCapabilities, BackendEvent, CapabilitySupport,
    DeviceInfo, InputDeviceInfo, InputStreamRequest, RtCallback, RtInputCallback, StreamRequest,
    SupportedBufferSize,
};
use crate::CallbackTimingProbe;

const NO_STREAM_ERROR: u8 = 0;
const CALLBACK_TOO_LARGE: u8 = 1;

/// v3 §5.1 CPAL adapter. No other engine module imports `cpal`.
pub struct CpalBackend {
    host: cpal::Host,
    previous_devices: Option<Vec<DeviceInfo>>,
    previous_default: Option<Option<String>>,
}

impl Default for CpalBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl CpalBackend {
    /// Creates an adapter for CPAL's platform default host.
    pub fn new() -> Self {
        Self {
            host: cpal::default_host(),
            previous_devices: None,
            previous_default: None,
        }
    }

    fn resolve_device(&self, device_id: Option<&str>) -> Result<cpal::Device, AudioError> {
        match device_id {
            Some(id) => {
                let parsed = cpal::DeviceId::from_str(id).map_err(map_cpal_error)?;
                self.host.device_by_id(&parsed).ok_or_else(|| {
                    AudioError::new(
                        AudioErrorKind::DeviceUnavailable,
                        format!("output device {id} is unavailable"),
                    )
                })
            }
            None => self.host.default_output_device().ok_or_else(|| {
                AudioError::new(AudioErrorKind::NoOutputDevice, "no default output device")
            }),
        }
    }

    fn device_info(&self, device: &cpal::Device) -> Result<DeviceInfo, AudioError> {
        let id = device.id().map_err(map_cpal_error)?.to_string();
        let name = device
            .description()
            .map_err(map_cpal_error)?
            .name()
            .to_owned();
        let default_id = self
            .host
            .default_output_device()
            .and_then(|default| default.id().ok())
            .map(|value| value.to_string());
        Ok(DeviceInfo {
            is_default_output: default_id.as_deref() == Some(id.as_str()),
            id,
            name,
        })
    }

    fn default_output_id(&self) -> Option<String> {
        self.host
            .default_output_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string())
    }
}

/// Open CPAL stream with RT-safe preallocated format conversion.
pub struct CpalOutputStream {
    stream: cpal::Stream,
    error_code: Arc<AtomicU8>,
    callback_too_large: Arc<AtomicBool>,
    maximum_frames: usize,
    timing: CallbackTimingProbe,
    last_timing_measurement_count: u64,
}

/// Open CPAL input stream with preallocated sample-format conversion.
pub struct CpalInputStream {
    stream: cpal::Stream,
    error_code: Arc<AtomicU8>,
}

impl AudioInputStream for CpalInputStream {
    fn start(&self) -> Result<(), AudioError> {
        self.stream.play().map_err(map_cpal_error)
    }

    fn stop(&self) -> Result<(), AudioError> {
        self.stream.pause().map_err(map_cpal_error)
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        let code = self.error_code.swap(NO_STREAM_ERROR, Ordering::AcqRel);
        (code != NO_STREAM_ERROR)
            .then(|| BackendEvent::StreamError {
                kind: decode_error_kind(code),
                message: "CPAL input stream callback failed".to_owned(),
            })
            .into_iter()
            .collect()
    }
}

impl AudioInputAdapter for CpalBackend {
    type InputStream = CpalInputStream;

    fn enumerate_input_devices(&mut self) -> Result<Vec<InputDeviceInfo>, AudioError> {
        let default_id = self
            .host
            .default_input_device()
            .and_then(|device| device.id().ok())
            .map(|id| id.to_string());
        self.host
            .input_devices()
            .map_err(map_cpal_error)?
            .map(|device| {
                let id = device.id().map_err(map_cpal_error)?.to_string();
                let name = device
                    .description()
                    .map_err(map_cpal_error)?
                    .name()
                    .to_owned();
                Ok(InputDeviceInfo {
                    is_default: default_id.as_deref() == Some(&id),
                    id,
                    name,
                })
            })
            .collect()
    }

    fn open_input(
        &mut self,
        request: InputStreamRequest,
        callback: RtInputCallback,
    ) -> Result<Self::InputStream, AudioError> {
        if request.sample_rate == 0 || request.channels == 0 || request.block_size == 0 {
            return Err(AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                "input sample rate, channels, and block size must be non-zero",
            ));
        }
        let device = match request.device_id.as_deref() {
            Some(id) => {
                let parsed = cpal::DeviceId::from_str(id).map_err(map_cpal_error)?;
                self.host.device_by_id(&parsed).ok_or_else(|| {
                    AudioError::new(
                        AudioErrorKind::DeviceUnavailable,
                        format!("input device {id} is unavailable"),
                    )
                })?
            }
            None => self.host.default_input_device().ok_or_else(|| {
                AudioError::new(AudioErrorKind::NoInputDevice, "no default input device")
            })?,
        };
        let supported = device
            .supported_input_configs()
            .map_err(map_cpal_error)?
            .filter(|config| {
                config.channels() == request.channels
                    && config.min_sample_rate() <= request.sample_rate
                    && config.max_sample_rate() >= request.sample_rate
                    && from_cpal_sample_format(config.sample_format()).is_some()
            })
            .min_by_key(|config| {
                if config.sample_format() == cpal::SampleFormat::F32 {
                    0
                } else {
                    1
                }
            })
            .ok_or_else(|| {
                AudioError::new(
                    AudioErrorKind::UnsupportedConfiguration,
                    "no matching input configuration",
                )
            })?;
        let format = supported.sample_format();
        let mut config = supported.with_sample_rate(request.sample_rate).config();
        config.buffer_size = cpal::BufferSize::Fixed(request.block_size);
        let capacity = request.block_size as usize * usize::from(request.channels);
        let error_code = Arc::new(AtomicU8::new(NO_STREAM_ERROR));
        let stream = match format {
            cpal::SampleFormat::I8 => {
                build_input_stream::<i8>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::I16 => {
                build_input_stream::<i16>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::I24 => {
                build_input_stream::<cpal::I24>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::I32 => {
                build_input_stream::<i32>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::I64 => {
                build_input_stream::<i64>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::U8 => {
                build_input_stream::<u8>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::U16 => {
                build_input_stream::<u16>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::U24 => {
                build_input_stream::<cpal::U24>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::U32 => {
                build_input_stream::<u32>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::U64 => {
                build_input_stream::<u64>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::F32 => {
                build_input_stream::<f32>(&device, config, callback, capacity, &error_code)
            }
            cpal::SampleFormat::F64 => {
                build_input_stream::<f64>(&device, config, callback, capacity, &error_code)
            }
            _ => Err(AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                "DSD input is unsupported",
            )),
        }?;
        Ok(CpalInputStream { stream, error_code })
    }
}

impl AudioOutputStream for CpalOutputStream {
    fn start(&self) -> Result<(), AudioError> {
        self.stream.play().map_err(map_cpal_error)
    }

    fn stop(&self) -> Result<(), AudioError> {
        self.stream.pause().map_err(map_cpal_error)
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        let code = self.error_code.swap(NO_STREAM_ERROR, Ordering::AcqRel);
        if code > CALLBACK_TOO_LARGE {
            let kind = decode_error_kind(code);
            events.push(BackendEvent::StreamError {
                kind,
                message: format!("CPAL stream callback reported {kind}"),
            });
        }
        if self.callback_too_large.swap(false, Ordering::AcqRel) {
            events.push(BackendEvent::CallbackBufferTooLarge {
                maximum_frames: self.maximum_frames,
            });
        }
        let timing = self.timing.summary();
        if timing.total_measurement_count != self.last_timing_measurement_count {
            self.last_timing_measurement_count = timing.total_measurement_count;
            events.push(BackendEvent::CallbackTiming(timing));
        }
        events
    }
}

impl AudioBackendAdapter for CpalBackend {
    type Stream = CpalOutputStream;

    fn enumerate_devices(&mut self) -> Result<Vec<DeviceInfo>, AudioError> {
        let mut devices = Vec::new();
        for device in self.host.output_devices().map_err(map_cpal_error)? {
            devices.push(self.device_info(&device)?);
        }
        Ok(devices)
    }

    fn query_capabilities(
        &mut self,
        device_id: Option<&str>,
    ) -> Result<BackendCapabilities, AudioError> {
        let device = self.resolve_device(device_id)?;
        let info = self.device_info(&device)?;
        let mut sample_formats = Vec::new();
        let mut buffer_sizes = Vec::new();
        for config in device.supported_output_configs().map_err(map_cpal_error)? {
            let format = from_cpal_sample_format(config.sample_format());
            if let Some(format) = format
                && !sample_formats.contains(&format)
            {
                sample_formats.push(format);
            }
            let size = from_cpal_buffer_size(*config.buffer_size());
            if !buffer_sizes.contains(&size) {
                buffer_sizes.push(size);
            }
        }
        let default_sample_rate = device
            .default_output_config()
            .ok()
            .map(|config| config.sample_rate());

        Ok(BackendCapabilities {
            device: info,
            sample_formats,
            buffer_sizes,
            default_sample_rate,
            // CPAL 0.18 does not expose portable pre-open queries for these modes.
            exclusive_mode: CapabilitySupport::Unknown,
            shared_mode: CapabilitySupport::Unknown,
            realtime_priority: CapabilitySupport::Unknown,
        })
    }

    fn open_output(
        &mut self,
        request: StreamRequest,
        callback: RtCallback,
    ) -> Result<Self::Stream, AudioError> {
        if request.sample_rate == 0
            || request.channels == 0
            || request.block_size == 0
            || request.max_callback_frames == 0
        {
            return Err(AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                "sample rate, channels, block size, and callback capacity must be non-zero",
            ));
        }
        let device = self.resolve_device(request.device_id.as_deref())?;
        let requested_format = request.sample_format.map(to_cpal_sample_format);
        let mut candidates: Vec<_> = device
            .supported_output_configs()
            .map_err(map_cpal_error)?
            .filter(|config| {
                config.channels() == request.channels
                    && config.min_sample_rate() <= request.sample_rate
                    && config.max_sample_rate() >= request.sample_rate
                    && requested_format.is_none_or(|format| format == config.sample_format())
                    && from_cpal_sample_format(config.sample_format()).is_some()
            })
            .collect();
        candidates.sort_by_key(|config| {
            if config.sample_format() == cpal::SampleFormat::F32 {
                0
            } else {
                1
            }
        });
        let supported = candidates.into_iter().next().ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                format!(
                    "device has no {} Hz / {} channel output configuration",
                    request.sample_rate, request.channels
                ),
            )
        })?;
        let sample_format = supported.sample_format();
        let mut config = supported.with_sample_rate(request.sample_rate).config();
        config.buffer_size = cpal::BufferSize::Fixed(request.block_size);
        let maximum_frames = request.max_callback_frames;
        let maximum_samples = maximum_frames
            .checked_mul(usize::from(request.channels))
            .ok_or_else(|| {
                AudioError::new(
                    AudioErrorKind::UnsupportedConfiguration,
                    "callback conversion buffer size overflow",
                )
            })?;
        let error_code = Arc::new(AtomicU8::new(NO_STREAM_ERROR));
        let callback_too_large = Arc::new(AtomicBool::new(false));
        let (stream, timing) = match sample_format {
            cpal::SampleFormat::I8 => build_stream::<i8>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I16 => build_stream::<i16>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I24 => build_stream::<cpal::I24>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I32 => build_stream::<i32>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I64 => build_stream::<i64>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U8 => build_stream::<u8>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U16 => build_stream::<u16>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U24 => build_stream::<cpal::U24>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U32 => build_stream::<u32>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U64 => build_stream::<u64>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::F32 => build_stream::<f32>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::F64 => build_stream::<f64>(
                &device,
                config,
                callback,
                maximum_samples,
                &error_code,
                &callback_too_large,
            ),
            _ => Err(AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                format!("DSD output format {sample_format} is not supported in Phase 0"),
            )),
        }?;

        Ok(CpalOutputStream {
            stream,
            error_code,
            callback_too_large,
            maximum_frames,
            timing,
            last_timing_measurement_count: 0,
        })
    }

    fn poll_events(&mut self) -> Result<Vec<BackendEvent>, AudioError> {
        let current_devices = self.enumerate_devices()?;
        let current_default = self.default_output_id();
        let mut events = Vec::new();

        if let Some(previous) = &self.previous_devices {
            let previous_ids: HashSet<&str> =
                previous.iter().map(|device| device.id.as_str()).collect();
            let current_ids: HashSet<&str> = current_devices
                .iter()
                .map(|device| device.id.as_str())
                .collect();
            for device in &current_devices {
                if !previous_ids.contains(device.id.as_str()) {
                    events.push(BackendEvent::DeviceAdded(device.clone()));
                }
            }
            for device in previous {
                if !current_ids.contains(device.id.as_str()) {
                    events.push(BackendEvent::DeviceRemoved {
                        device_id: device.id.clone(),
                    });
                }
            }
        }
        if self
            .previous_default
            .as_ref()
            .is_some_and(|previous| previous != &current_default)
        {
            events.push(BackendEvent::DefaultOutputChanged {
                device_id: current_default.clone(),
            });
        }
        self.previous_devices = Some(current_devices);
        self.previous_default = Some(current_default);
        Ok(events)
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut callback: RtCallback,
    maximum_samples: usize,
    error_code: &Arc<AtomicU8>,
    callback_too_large: &Arc<AtomicBool>,
) -> Result<(cpal::Stream, CallbackTimingProbe), AudioError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let mut scratch = vec![0.0; maximum_samples];
    let timing = CallbackTimingProbe::new_arrival_intervals();
    let callback_timing = timing.clone();
    let callback_frames = match config.buffer_size {
        cpal::BufferSize::Fixed(frames) => frames,
        cpal::BufferSize::Default => 0,
    };
    let deadline_ns = u64::from(callback_frames).saturating_mul(1_000_000_000)
        / u64::from(config.sample_rate.max(1));
    let overflow = Arc::clone(callback_too_large);
    let errors = Arc::clone(error_code);
    device
        .build_output_stream::<T, _, _>(
            config,
            move |output, info| {
                let timestamp = info.timestamp().callback.as_nanos();
                callback_timing
                    .record_timestamp(u64::try_from(timestamp).unwrap_or(u64::MAX), deadline_ns);
                if output.len() > scratch.len() {
                    output.fill(<T as cpal::Sample>::EQUILIBRIUM);
                    overflow.store(true, Ordering::Release);
                    return;
                }
                let working = &mut scratch[..output.len()];
                callback(working);
                for (destination, source) in output.iter_mut().zip(working) {
                    *destination = <T as cpal::Sample>::from_sample(*source);
                }
            },
            move |error| {
                errors.store(encode_error_kind(error.kind()), Ordering::Release);
            },
            None,
        )
        .map(|stream| (stream, timing))
        .map_err(map_cpal_error)
}

fn build_input_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut callback: RtInputCallback,
    maximum_samples: usize,
    error_code: &Arc<AtomicU8>,
) -> Result<cpal::Stream, AudioError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let mut scratch = vec![0.0; maximum_samples];
    let errors = Arc::clone(error_code);
    device
        .build_input_stream::<T, _, _>(
            config,
            move |input, _| {
                if input.len() > scratch.len() {
                    return;
                }
                for (destination, source) in scratch.iter_mut().zip(input) {
                    *destination = <f32 as cpal::Sample>::from_sample(*source);
                }
                callback(&scratch[..input.len()]);
            },
            move |error| errors.store(encode_error_kind(error.kind()), Ordering::Release),
            None,
        )
        .map_err(map_cpal_error)
}

fn from_cpal_buffer_size(value: cpal::SupportedBufferSize) -> SupportedBufferSize {
    match value {
        cpal::SupportedBufferSize::Range { min, max } => SupportedBufferSize::Range { min, max },
        cpal::SupportedBufferSize::Unknown => SupportedBufferSize::Unknown,
    }
}

fn from_cpal_sample_format(value: cpal::SampleFormat) -> Option<AudioSampleFormat> {
    match value {
        cpal::SampleFormat::I8 => Some(AudioSampleFormat::I8),
        cpal::SampleFormat::I16 => Some(AudioSampleFormat::I16),
        cpal::SampleFormat::I24 => Some(AudioSampleFormat::I24),
        cpal::SampleFormat::I32 => Some(AudioSampleFormat::I32),
        cpal::SampleFormat::I64 => Some(AudioSampleFormat::I64),
        cpal::SampleFormat::U8 => Some(AudioSampleFormat::U8),
        cpal::SampleFormat::U16 => Some(AudioSampleFormat::U16),
        cpal::SampleFormat::U24 => Some(AudioSampleFormat::U24),
        cpal::SampleFormat::U32 => Some(AudioSampleFormat::U32),
        cpal::SampleFormat::U64 => Some(AudioSampleFormat::U64),
        cpal::SampleFormat::F32 => Some(AudioSampleFormat::F32),
        cpal::SampleFormat::F64 => Some(AudioSampleFormat::F64),
        _ => None,
    }
}

fn to_cpal_sample_format(value: AudioSampleFormat) -> cpal::SampleFormat {
    match value {
        AudioSampleFormat::I8 => cpal::SampleFormat::I8,
        AudioSampleFormat::I16 => cpal::SampleFormat::I16,
        AudioSampleFormat::I24 => cpal::SampleFormat::I24,
        AudioSampleFormat::I32 => cpal::SampleFormat::I32,
        AudioSampleFormat::I64 => cpal::SampleFormat::I64,
        AudioSampleFormat::U8 => cpal::SampleFormat::U8,
        AudioSampleFormat::U16 => cpal::SampleFormat::U16,
        AudioSampleFormat::U24 => cpal::SampleFormat::U24,
        AudioSampleFormat::U32 => cpal::SampleFormat::U32,
        AudioSampleFormat::U64 => cpal::SampleFormat::U64,
        AudioSampleFormat::F32 => cpal::SampleFormat::F32,
        AudioSampleFormat::F64 => cpal::SampleFormat::F64,
    }
}

fn map_cpal_error(error: cpal::Error) -> AudioError {
    AudioError::new(map_error_kind(error.kind()), error.to_string())
}

fn map_error_kind(kind: cpal::ErrorKind) -> AudioErrorKind {
    match kind {
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::DeviceChanged => {
            AudioErrorKind::DeviceUnavailable
        }
        cpal::ErrorKind::PermissionDenied => AudioErrorKind::PermissionDenied,
        cpal::ErrorKind::DeviceBusy => AudioErrorKind::DeviceBusy,
        cpal::ErrorKind::UnsupportedConfig
        | cpal::ErrorKind::UnsupportedOperation
        | cpal::ErrorKind::InvalidInput => AudioErrorKind::UnsupportedConfiguration,
        cpal::ErrorKind::HostUnavailable => AudioErrorKind::HostUnavailable,
        cpal::ErrorKind::RealtimeDenied => AudioErrorKind::RealtimePriorityDenied,
        cpal::ErrorKind::Xrun => AudioErrorKind::Xrun,
        cpal::ErrorKind::StreamInvalidated => AudioErrorKind::StreamInvalidated,
        _ => AudioErrorKind::Backend,
    }
}

fn encode_error_kind(kind: cpal::ErrorKind) -> u8 {
    match map_error_kind(kind) {
        AudioErrorKind::NoInputDevice => 1,
        AudioErrorKind::NoOutputDevice => 2,
        AudioErrorKind::DeviceUnavailable => 3,
        AudioErrorKind::PermissionDenied => 4,
        AudioErrorKind::DeviceBusy => 5,
        AudioErrorKind::UnsupportedConfiguration => 6,
        AudioErrorKind::HostUnavailable => 7,
        AudioErrorKind::RealtimePriorityDenied => 8,
        AudioErrorKind::Xrun => 9,
        AudioErrorKind::StreamInvalidated => 10,
        AudioErrorKind::Backend => 11,
    }
}

fn decode_error_kind(code: u8) -> AudioErrorKind {
    match code {
        1 => AudioErrorKind::NoInputDevice,
        2 => AudioErrorKind::NoOutputDevice,
        3 => AudioErrorKind::DeviceUnavailable,
        4 => AudioErrorKind::PermissionDenied,
        5 => AudioErrorKind::DeviceBusy,
        6 => AudioErrorKind::UnsupportedConfiguration,
        7 => AudioErrorKind::HostUnavailable,
        8 => AudioErrorKind::RealtimePriorityDenied,
        9 => AudioErrorKind::Xrun,
        10 => AudioErrorKind::StreamInvalidated,
        _ => AudioErrorKind::Backend,
    }
}
