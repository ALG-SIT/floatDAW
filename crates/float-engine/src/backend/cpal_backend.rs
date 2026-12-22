//! CPAL 0.18.x implementation isolated behind `AudioBackendAdapter`.

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::{
    AudioBackendAdapter, AudioError, AudioErrorKind, AudioInputAdapter, AudioInputStream,
    AudioOutputStream, AudioSampleFormat, BackendCapabilities, BackendEvent, CapabilitySupport,
    DeviceInfo, InputDeviceInfo, InputStreamRequest, RtCallback, RtInputCallback,
    RtInputMetadataCallback, StreamRequest, SupportedBufferSize,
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

    /// Resolves a valid device buffer before callback/plugin storage is prepared.
    /// The selected configuration uses the same format preference as `open_output`.
    pub fn output_block_size(&self, request: &StreamRequest) -> Result<u32, AudioError> {
        let device = self.resolve_device(request.device_id.as_deref())?;
        let supported = select_output_config(&device, request)?;
        supported_block_size(request.block_size, *supported.buffer_size())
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
            max_output_channels: device
                .supported_output_configs()
                .ok()
                .and_then(|configs| configs.map(|config| config.channels()).max()),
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
    callback_frames: Arc<AtomicU32>,
    mapping_fallback: bool,
}

/// Open CPAL input stream with preallocated sample-format conversion.
pub struct CpalInputStream {
    #[cfg(not(target_os = "linux"))]
    stream: cpal::Stream,
    // Control thread only. Some ALSA PCMs cannot pause; stopping them is terminal.
    #[cfg(target_os = "linux")]
    stream: std::sync::Mutex<Option<cpal::Stream>>,
    error_code: Arc<AtomicU8>,
}

impl CpalOutputStream {
    /// Whether the requested physical output assignment was unavailable.
    pub fn mapping_fallback(&self) -> bool {
        self.mapping_fallback
    }
}

#[cfg(target_os = "linux")]
impl CpalInputStream {
    fn input_handle(&self) -> Result<std::sync::MutexGuard<'_, Option<cpal::Stream>>, AudioError> {
        self.stream
            .lock()
            .map_err(|_| AudioError::new(AudioErrorKind::Backend, "input control lock poisoned"))
    }
}

impl AudioInputStream for CpalInputStream {
    fn start(&self) -> Result<(), AudioError> {
        #[cfg(target_os = "linux")]
        return self
            .input_handle()?
            .as_ref()
            .ok_or_else(|| {
                AudioError::new(
                    AudioErrorKind::StreamInvalidated,
                    "input closed; reopen for a new take",
                )
            })?
            .play()
            .map_err(map_cpal_error);
        #[cfg(not(target_os = "linux"))]
        self.stream.play().map_err(map_cpal_error)
    }

    fn stop(&self) -> Result<(), AudioError> {
        #[cfg(target_os = "linux")]
        {
            let mut handle = self.input_handle()?;
            let Some(stream) = handle.as_ref() else {
                return Ok(());
            };
            match stream.pause() {
                Err(error) if error.kind() == cpal::ErrorKind::UnsupportedOperation => {
                    // CPAL ALSA Drop wakes and joins the input worker. Never report
                    // a successful stop while the producer can still feed the writer.
                    drop(handle.take());
                    Ok(())
                }
                result => result.map_err(map_cpal_error),
            }
        }
        #[cfg(not(target_os = "linux"))]
        self.stream.pause().map_err(map_cpal_error)
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        take_input_stream_events(&self.error_code)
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
        mut callback: RtInputCallback,
    ) -> Result<Self::InputStream, AudioError> {
        <Self as AudioInputAdapter>::open_input_with_metadata(
            self,
            request,
            Box::new(move |samples, _, _| callback(samples)),
        )
    }

    fn open_input_with_metadata(
        &mut self,
        request: InputStreamRequest,
        callback: RtInputMetadataCallback,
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
                input_config_channel_candidate(request.channels, config.channels())
                    && config.min_sample_rate() <= request.sample_rate
                    && config.max_sample_rate() >= request.sample_rate
                    && from_cpal_sample_format(config.sample_format()).is_some()
            })
            .collect::<Vec<_>>();
        let source_channels = choose_input_source_channels(
            request.channels,
            &supported
                .iter()
                .map(cpal::SupportedStreamConfigRange::channels)
                .collect::<Vec<_>>(),
        )
        .ok_or_else(|| {
            AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                "no matching input configuration",
            )
        })?;
        let supported = supported
            .into_iter()
            .filter(|config| config.channels() == source_channels)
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
        let block_size = supported_block_size(request.block_size, *supported.buffer_size())?;
        let mut config = supported.with_sample_rate(request.sample_rate).config();
        config.buffer_size = cpal::BufferSize::Fixed(block_size);
        let capacity = block_size as usize * usize::from(source_channels);
        let error_code = Arc::new(AtomicU8::new(NO_STREAM_ERROR));
        let stream = match format {
            cpal::SampleFormat::I8 => build_input_stream::<i8>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::I16 => build_input_stream::<i16>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::I24 => build_input_stream::<cpal::I24>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::I32 => build_input_stream::<i32>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::I64 => build_input_stream::<i64>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::U8 => build_input_stream::<u8>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::U16 => build_input_stream::<u16>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::U24 => build_input_stream::<cpal::U24>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::U32 => build_input_stream::<u32>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::U64 => build_input_stream::<u64>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::F32 => build_input_stream::<f32>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            cpal::SampleFormat::F64 => build_input_stream::<f64>(
                &device,
                config,
                callback,
                capacity,
                source_channels,
                request.channels,
                &error_code,
            ),
            _ => Err(AudioError::new(
                AudioErrorKind::UnsupportedConfiguration,
                "DSD input is unsupported",
            )),
        }?;
        Ok(CpalInputStream {
            #[cfg(not(target_os = "linux"))]
            stream,
            #[cfg(target_os = "linux")]
            stream: std::sync::Mutex::new(Some(stream)),
            error_code,
        })
    }
}

impl AudioOutputStream for CpalOutputStream {
    fn actual_callback_frames(&self) -> Option<u32> {
        match self.callback_frames.load(Ordering::Acquire) {
            0 => None,
            frames => Some(frames),
        }
    }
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
        let supported = select_output_config(&device, &request)?;
        let sample_format = supported.sample_format();
        let requested_mapping = request.master_output;
        let (mapping, mapping_fallback) = if request.channels == 2 {
            resolve_output_mapping(requested_mapping, supported.channels())
        } else {
            (requested_mapping, false)
        };
        let mut config = supported.with_sample_rate(request.sample_rate).config();
        config.buffer_size = cpal::BufferSize::Fixed(request.block_size);
        let maximum_frames = request.max_callback_frames;
        let maximum_samples = maximum_frames
            .checked_mul(usize::from(config.channels).max(usize::from(request.channels)))
            .ok_or_else(|| {
                AudioError::new(
                    AudioErrorKind::UnsupportedConfiguration,
                    "callback conversion buffer size overflow",
                )
            })?;
        let error_code = Arc::new(AtomicU8::new(NO_STREAM_ERROR));
        let callback_too_large = Arc::new(AtomicBool::new(false));
        let (stream, timing, callback_frames) = match sample_format {
            cpal::SampleFormat::I8 => build_stream::<i8>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I16 => build_stream::<i16>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I24 => build_stream::<cpal::I24>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I32 => build_stream::<i32>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::I64 => build_stream::<i64>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U8 => build_stream::<u8>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U16 => build_stream::<u16>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U24 => build_stream::<cpal::U24>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U32 => build_stream::<u32>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::U64 => build_stream::<u64>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::F32 => build_stream::<f32>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
                &error_code,
                &callback_too_large,
            ),
            cpal::SampleFormat::F64 => build_stream::<f64>(
                &device,
                config,
                callback,
                maximum_samples,
                (mapping, request.channels),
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
            callback_frames,
            mapping_fallback,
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

fn select_output_config(
    device: &cpal::Device,
    request: &StreamRequest,
) -> Result<cpal::SupportedStreamConfigRange, AudioError> {
    let requested_format = request.sample_format.map(to_cpal_sample_format);
    let mut candidates: Vec<_> = device
        .supported_output_configs()
        .map_err(map_cpal_error)?
        .filter(|config| {
            (request.channels == 2 || config.channels() == request.channels)
                && config.min_sample_rate() <= request.sample_rate
                && config.max_sample_rate() >= request.sample_rate
                && requested_format.is_none_or(|format| format == config.sample_format())
                && from_cpal_sample_format(config.sample_format()).is_some()
        })
        .collect();
    let required = request
        .master_output
        .required_channels()
        .unwrap_or(u16::MAX);
    candidates.sort_by_key(|config| {
        (
            output_channel_rank(config.channels(), required),
            config.channels(),
            if config.sample_format() == cpal::SampleFormat::F32 {
                0
            } else {
                1
            },
        )
    });
    candidates.into_iter().next().ok_or_else(|| {
        AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            format!(
                "device has no {} Hz / {} channel output configuration",
                request.sample_rate, request.channels
            ),
        )
    })
}

fn output_channel_rank(channels: u16, required: u16) -> u8 {
    if channels >= required {
        0
    } else if channels >= 2 {
        1
    } else {
        2
    }
}

fn resolve_output_mapping(
    mapping: crate::MasterOutputMapping,
    channels: u16,
) -> (crate::MasterOutputMapping, bool) {
    if mapping.required_channels().is_some_and(|n| n <= channels) {
        return (mapping, false);
    }
    (
        crate::MasterOutputMapping {
            mode: if channels < 2 {
                crate::MasterOutputMode::Mono
            } else {
                mapping.mode
            },
            first_channel: 1,
        },
        true,
    )
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut callback: RtCallback,
    maximum_samples: usize,
    output_layout: (crate::MasterOutputMapping, u16),
    error_code: &Arc<AtomicU8>,
    callback_too_large: &Arc<AtomicBool>,
) -> Result<(cpal::Stream, CallbackTimingProbe, Arc<AtomicU32>), AudioError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let (mapping, source_channels) = output_layout;
    let source_channels = usize::from(source_channels);
    let mut scratch = vec![0.0; maximum_samples];
    let mut mapped = vec![0.0; maximum_samples];
    let timing = CallbackTimingProbe::new_arrival_intervals();
    let callback_timing = timing.clone();
    let callback_frames = Arc::new(AtomicU32::new(0));
    let observed_frames = Arc::clone(&callback_frames);
    let channels = usize::from(config.channels.max(1));
    let sample_rate = config.sample_rate;
    let mut previous_deadline_ns = 0;
    let overflow = Arc::clone(callback_too_large);
    let errors = Arc::clone(error_code);
    device
        .build_output_stream::<T, _, _>(
            config,
            move |output, info| {
                let timestamp = info.timestamp().callback.as_nanos();
                callback_timing.record_timestamp(
                    u64::try_from(timestamp).unwrap_or(u64::MAX),
                    previous_deadline_ns,
                );
                let frames = u32::try_from(output.len() / channels).unwrap_or(u32::MAX);
                observed_frames.store(frames, Ordering::Release);
                // Arrival spacing belongs to the *previous* delivered block;
                // using this block or the requested size miscounts variable IO.
                previous_deadline_ns = callback_period_ns(frames, sample_rate);
                if output.len() > mapped.len()
                    || (output.len() / channels).saturating_mul(source_channels) > scratch.len()
                {
                    output.fill(<T as cpal::Sample>::EQUILIBRIUM);
                    overflow.store(true, Ordering::Release);
                    return;
                }
                let frames = output.len() / channels;
                let working = &mut scratch[..frames * source_channels];
                callback(working);
                let mapped = &mut mapped[..output.len()];
                if source_channels == 2 {
                    crate::map_master_output(working, mapped, channels as u16, mapping);
                } else {
                    mapped.fill(0.0);
                    mapped[..working.len()].copy_from_slice(working);
                }
                for (destination, source) in output.iter_mut().zip(mapped) {
                    *destination = <T as cpal::Sample>::from_sample(*source);
                }
            },
            move |error| {
                errors.store(encode_error_kind(error.kind()), Ordering::Release);
            },
            None,
        )
        .map(|stream| (stream, timing, callback_frames))
        .map_err(map_cpal_error)
}

fn callback_period_ns(frames: u32, sample_rate: u32) -> u64 {
    u64::from(frames).saturating_mul(1_000_000_000) / u64::from(sample_rate.max(1))
}

#[cfg(test)]
mod callback_buffer_tests {
    use super::*;

    #[test]
    fn invalid_mono_target_falls_back_to_mono_channel_one() {
        let requested = crate::MasterOutputMapping {
            mode: crate::MasterOutputMode::Mono,
            first_channel: 5,
        };
        let (mapping, fallback) = resolve_output_mapping(requested, 2);
        assert!(fallback);
        assert_eq!(
            mapping,
            crate::MasterOutputMapping {
                mode: crate::MasterOutputMode::Mono,
                first_channel: 1
            }
        );
        let mut output = [0.0; 2];
        crate::map_master_output(&[0.8, 0.2], &mut output, 2, mapping);
        assert_eq!(output, [0.5, 0.0]);
    }

    #[test]
    fn output_config_prefers_sufficient_channels_then_stereo_fallback() {
        assert!(output_channel_rank(8, 4) < output_channel_rank(2, 4));
        assert!(output_channel_rank(2, 4) < output_channel_rank(1, 4));
        assert_eq!(output_channel_rank(4, 4), 0);
    }

    #[test]
    fn host_callback_budget_detects_missed_periods_after_buffer_rounding() {
        let probe = CallbackTimingProbe::new_arrival_intervals();
        let actual = callback_period_ns(256, 48_000);
        probe.record_timestamp(1, 0);
        probe.record_timestamp(1 + actual, actual);
        probe.record_timestamp(1 + actual * 3, actual);
        assert_eq!(probe.summary().xrun_count, 1);
        // A requested 960-frame budget would silently miss this real gap.
        let requested = CallbackTimingProbe::new_arrival_intervals();
        requested.record_timestamp(1, 0);
        requested.record_timestamp(1 + actual, callback_period_ns(960, 48_000));
        requested.record_timestamp(1 + actual * 3, callback_period_ns(960, 48_000));
        assert_eq!(requested.summary().xrun_count, 0);
    }

    #[test]
    fn variable_callback_arrivals_use_the_previous_blocks_duration() {
        let probe = CallbackTimingProbe::new_arrival_intervals();
        let long = callback_period_ns(960, 48_000);
        let short = callback_period_ns(256, 48_000);
        probe.record_timestamp(1, 0);
        probe.record_timestamp(1 + long, long);
        probe.record_timestamp(1 + long + short, short);
        assert_eq!(probe.summary().xrun_count, 0);
    }

    #[test]
    fn input_config_filter_preserves_stereo_fallback_for_mono_capture() {
        let select = |requested, configs: &[u16]| {
            let candidates: Vec<_> = configs
                .iter()
                .copied()
                .filter(|&channels| input_config_channel_candidate(requested, channels))
                .collect();
            choose_input_source_channels(requested, &candidates)
        };
        assert_eq!(select(1, &[2]), Some(2));
        assert_eq!(select(1, &[2, 1]), Some(1));
        assert_eq!(select(2, &[1]), None);
        assert_eq!(select(2, &[1, 2]), Some(2));
    }

    #[test]
    fn mono_capture_uses_stereo_only_hardware_with_allocation_free_downmix() {
        assert_eq!(choose_input_source_channels(1, &[2]), Some(2));
        assert_eq!(choose_input_source_channels(1, &[1, 2]), Some(1));
        assert_eq!(choose_input_source_channels(2, &[1]), None);

        let mut samples = [1.0, 3.0, -1.0, 1.0];
        let output_len = convert_input_channels_in_place(&mut samples, 2, 1);
        assert_eq!(&samples[..output_len], &[2.0, 0.0]);
    }

    #[test]
    fn input_stream_error_preserves_first_kind_and_never_fabricates_overrun_for_unknown_backend() {
        let slot = AtomicU8::new(NO_STREAM_ERROR);
        record_input_stream_error(&slot, cpal::ErrorKind::Xrun);
        record_input_stream_error(&slot, cpal::ErrorKind::Other);
        let events = take_input_stream_events(&slot);
        assert_eq!(events.len(), 1);
        match &events[0] {
            BackendEvent::StreamError { kind, message } => {
                assert_eq!(*kind, AudioErrorKind::Xrun);
                assert!(
                    message.to_lowercase().contains("overrun"),
                    "expected overrun detail for Xrun, got: {message}"
                );
            }
            other => panic!("expected StreamError, got {other:?}"),
        }
        assert!(take_input_stream_events(&slot).is_empty());

        record_input_stream_error(&slot, cpal::ErrorKind::Other);
        let unknown = take_input_stream_events(&slot);
        assert_eq!(unknown.len(), 1);
        match &unknown[0] {
            BackendEvent::StreamError { kind, message } => {
                assert_eq!(*kind, AudioErrorKind::Backend);
                let lower = message.to_lowercase();
                assert!(
                    !lower.contains("overrun") && !lower.contains("xrun"),
                    "unknown CPAL backend error must not claim overrun: {message}"
                );
            }
            other => panic!("expected StreamError, got {other:?}"),
        }

        record_input_stream_error(&slot, cpal::ErrorKind::DeviceNotAvailable);
        assert!(matches!(
            take_input_stream_events(&slot).as_slice(),
            [BackendEvent::StreamError {
                kind: AudioErrorKind::DeviceUnavailable,
                ..
            }]
        ));

        record_input_stream_error(&slot, cpal::ErrorKind::StreamInvalidated);
        assert!(matches!(
            take_input_stream_events(&slot).as_slice(),
            [BackendEvent::StreamError {
                kind: AudioErrorKind::StreamInvalidated,
                ..
            }]
        ));
    }
}

fn build_input_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut callback: RtInputMetadataCallback,
    maximum_samples: usize,
    source_channels: u16,
    requested_channels: u16,
    error_code: &Arc<AtomicU8>,
) -> Result<cpal::Stream, AudioError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let mut scratch = vec![0.0; maximum_samples];
    let errors = Arc::clone(error_code);
    let mut capture_frame = 0_u64;
    device
        .build_input_stream::<T, _, _>(
            config,
            move |input, info| {
                if input.len() > scratch.len()
                    || !input.len().is_multiple_of(usize::from(source_channels))
                {
                    capture_frame = capture_frame
                        .saturating_add(input.len() as u64 / u64::from(source_channels));
                    let timestamp_ns = u64::try_from(info.timestamp().capture.as_nanos()).ok();
                    callback(&[], capture_frame, timestamp_ns);
                    return;
                }
                for (destination, source) in scratch.iter_mut().zip(input) {
                    *destination = <f32 as cpal::Sample>::from_sample(*source);
                }
                let samples = &mut scratch[..input.len()];
                let output_len =
                    convert_input_channels_in_place(samples, source_channels, requested_channels);
                let frame_start = capture_frame;
                let frames = output_len / usize::from(requested_channels.max(1));
                capture_frame = capture_frame.saturating_add(frames as u64);
                let timestamp_ns = u64::try_from(info.timestamp().capture.as_nanos()).ok();
                callback(&samples[..output_len], frame_start, timestamp_ns);
            },
            move |error| record_input_stream_error(&errors, error.kind()),
            None,
        )
        .map_err(map_cpal_error)
}

fn record_input_stream_error(slot: &AtomicU8, kind: cpal::ErrorKind) {
    let _ = slot.compare_exchange(
        NO_STREAM_ERROR,
        encode_error_kind(kind),
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

fn take_input_stream_events(slot: &AtomicU8) -> Vec<BackendEvent> {
    let code = slot.swap(NO_STREAM_ERROR, Ordering::AcqRel);
    (code != NO_STREAM_ERROR)
        .then(|| {
            let kind = decode_error_kind(code);
            BackendEvent::StreamError {
                kind,
                message: input_stream_error_message(kind).to_owned(),
            }
        })
        .into_iter()
        .collect()
}

fn input_stream_error_message(kind: AudioErrorKind) -> &'static str {
    match kind {
        AudioErrorKind::Xrun => "audio input buffer overrun (xrun)",
        AudioErrorKind::DeviceUnavailable => "audio input device became unavailable",
        AudioErrorKind::PermissionDenied => "audio input permission denied",
        AudioErrorKind::DeviceBusy => "audio input device is busy",
        AudioErrorKind::UnsupportedConfiguration => {
            "audio input stream configuration is unsupported"
        }
        AudioErrorKind::HostUnavailable => "audio host became unavailable",
        AudioErrorKind::RealtimePriorityDenied => "realtime priority for audio input was denied",
        AudioErrorKind::StreamInvalidated => "audio input stream was invalidated",
        AudioErrorKind::NoInputDevice => "no audio input device is available",
        AudioErrorKind::NoOutputDevice => "no audio output device is available",
        AudioErrorKind::Backend => "audio input stream failed (unspecified backend error)",
    }
}

fn input_config_channel_candidate(requested: u16, channels: u16) -> bool {
    requested == 2 || channels == requested || (requested == 1 && channels == 2)
}

fn choose_input_source_channels(requested: u16, available: &[u16]) -> Option<u16> {
    if available.contains(&requested) {
        Some(requested)
    } else if requested == 1 && available.contains(&2) {
        Some(2)
    } else {
        None
    }
}

fn convert_input_channels_in_place(
    samples: &mut [f32],
    source_channels: u16,
    requested_channels: u16,
) -> usize {
    if source_channels == requested_channels {
        return samples.len();
    }
    if source_channels == 2 && requested_channels == 1 {
        let frames = samples.len() / 2;
        for frame in 0..frames {
            let left = samples[frame * 2];
            let right = samples[frame * 2 + 1];
            samples[frame] = (left + right) * 0.5;
        }
        return frames;
    }
    0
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

fn supported_block_size(
    requested: u32,
    range: cpal::SupportedBufferSize,
) -> Result<u32, AudioError> {
    if requested == 0 {
        return Err(AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            "buffer size must be non-zero",
        ));
    }
    match range {
        cpal::SupportedBufferSize::Range { min, max } if max >= min && max > 0 => {
            Ok(requested.clamp(min.max(1), max))
        }
        cpal::SupportedBufferSize::Unknown => Ok(requested),
        _ => Err(AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            "device reports an invalid buffer range",
        )),
    }
}

#[cfg(test)]
mod buffer_negotiation_tests {
    use super::*;
    #[test]
    fn clamps_out_of_range_device_request_before_callback_setup() {
        let range = cpal::SupportedBufferSize::Range { min: 15, max: 960 };
        assert_eq!(supported_block_size(1024, range).unwrap(), 960);
        assert_eq!(supported_block_size(8, range).unwrap(), 15);
        assert_eq!(supported_block_size(512, range).unwrap(), 512);
    }
    #[test]
    fn unknown_range_preserves_request_and_invalid_ranges_are_rejected() {
        assert_eq!(
            supported_block_size(1024, cpal::SupportedBufferSize::Unknown).unwrap(),
            1024
        );
        assert!(supported_block_size(0, cpal::SupportedBufferSize::Unknown).is_err());
        assert!(
            supported_block_size(512, cpal::SupportedBufferSize::Range { min: 960, max: 15 })
                .is_err()
        );
        assert!(
            supported_block_size(512, cpal::SupportedBufferSize::Range { min: 0, max: 0 }).is_err()
        );
    }
}
#[cfg(all(test, target_os = "linux"))]
mod linux_capture_tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated ALSA default routed to a non-pausable PulseAudio monitor"]
    fn stop_nonpausable_input() {
        assert_eq!(
            std::env::var("FLOAT_TEST_VIRTUAL_INPUT").as_deref(),
            Ok("1")
        );
        let frames = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&frames);
        let stream = CpalBackend::new()
            .open_input(
                InputStreamRequest {
                    device_id: Some("alsa:default".into()),
                    sample_rate: 48000,
                    channels: 2,
                    block_size: 256,
                },
                Box::new(move |samples| {
                    seen.fetch_add(samples.len() / 2, Ordering::Relaxed);
                }),
            )
            .unwrap();
        stream.start().unwrap();
        let start = std::time::Instant::now();
        while frames.load(Ordering::Relaxed) == 0 {
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        stream.stop().unwrap();
        assert_eq!(
            Arc::strong_count(&frames),
            1,
            "callback must have been dropped"
        );
        stream.stop().unwrap();
        assert!(stream.start().is_err());
    }
}
