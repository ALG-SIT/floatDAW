//! Deterministic manual backend for CI and offline rendering.

use super::{
    AudioBackendAdapter, AudioError, AudioInputAdapter, AudioInputStream, AudioOutputStream,
    AudioSampleFormat, BackendCapabilities, BackendEvent, CapabilitySupport, DeviceInfo,
    InputDeviceInfo, InputStreamRequest, RtCallback, RtInputCallback, RtInputMetadataCallback,
    StreamRequest, SupportedBufferSize,
};
use crate::CallbackTimingProbe;

/// v3 §5.1 device-free manual callback backend.
#[derive(Default)]
pub struct NullBackend {
    events: Vec<BackendEvent>,
}

impl NullBackend {
    /// Creates an empty manual backend.
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    /// Injects a structured backend event for deterministic tests.
    pub fn push_event(&mut self, event: BackendEvent) {
        self.events.push(event);
    }
}

/// Manual output handle whose callback is driven by caller-provided buffers.
pub struct NullOutputStream {
    request: StreamRequest,
    callback: RtCallback,
    timing: CallbackTimingProbe,
    last_timing_measurement_count: u64,
}

/// Deterministic synthetic input handle driven by tests or offline hosts.
pub struct NullInputStream {
    request: InputStreamRequest,
    callback: RtInputCallback,
    metadata_callback: Option<RtInputMetadataCallback>,
    capture_frame: u64,
}

impl NullInputStream {
    /// Injects one correctly sized interleaved input block.
    pub fn inject(&mut self, input: &[f32]) -> Result<(), AudioError> {
        let expected = self.request.block_size as usize * usize::from(self.request.channels);
        if input.len() != expected {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                format!(
                    "NullBackend expected {expected} input samples, got {}",
                    input.len()
                ),
            ));
        }
        (self.callback)(input);
        if let Some(callback) = &mut self.metadata_callback {
            callback(input, self.capture_frame, None);
        }
        self.capture_frame = self
            .capture_frame
            .saturating_add(input.len() as u64 / usize::from(self.request.channels) as u64);
        Ok(())
    }
}

impl AudioInputStream for NullInputStream {
    fn start(&self) -> Result<(), AudioError> {
        Ok(())
    }
    fn stop(&self) -> Result<(), AudioError> {
        Ok(())
    }
    fn poll_events(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }
}

impl AudioInputAdapter for NullBackend {
    type InputStream = NullInputStream;

    fn enumerate_input_devices(&mut self) -> Result<Vec<InputDeviceInfo>, AudioError> {
        Ok(vec![InputDeviceInfo {
            id: "null-synthetic".to_owned(),
            name: "Synthetic input".to_owned(),
            is_default: true,
        }])
    }

    fn open_input(
        &mut self,
        request: InputStreamRequest,
        callback: RtInputCallback,
    ) -> Result<Self::InputStream, AudioError> {
        if request.channels == 0 || request.block_size == 0 || request.sample_rate == 0 {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                "input sample rate, channels, and block size must be non-zero",
            ));
        }
        Ok(NullInputStream {
            request,
            callback,
            metadata_callback: None,
            capture_frame: 0,
        })
    }

    fn open_input_with_metadata(
        &mut self,
        request: InputStreamRequest,
        callback: RtInputMetadataCallback,
    ) -> Result<Self::InputStream, AudioError> {
        if request.channels == 0 || request.block_size == 0 || request.sample_rate == 0 {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                "input sample rate, channels, and block size must be non-zero",
            ));
        }
        Ok(NullInputStream {
            request,
            callback: Box::new(|_| {}),
            metadata_callback: Some(callback),
            capture_frame: 0,
        })
    }
}

impl NullOutputStream {
    /// Returns the configured fixed callback frame count.
    pub const fn block_size(&self) -> u32 {
        self.request.block_size
    }

    /// Drives exactly one callback into a correctly sized interleaved buffer.
    pub fn process_block(&mut self, output: &mut [f32]) -> Result<(), AudioError> {
        let expected =
            usize::from(self.request.channels).saturating_mul(self.request.block_size as usize);
        if output.len() != expected {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                format!(
                    "NullBackend expected {expected} interleaved samples, got {}",
                    output.len()
                ),
            ));
        }
        (self.callback)(output);
        Ok(())
    }

    /// Drives one callback and records a caller-supplied synthetic native timestamp.
    pub fn process_block_at(
        &mut self,
        output: &mut [f32],
        timestamp_ns: u64,
    ) -> Result<(), AudioError> {
        let deadline_ns = u64::from(self.request.block_size).saturating_mul(1_000_000_000)
            / u64::from(self.request.sample_rate.max(1));
        self.timing.record_timestamp(timestamp_ns, deadline_ns);
        self.process_block(output)
    }

    /// Drives consecutive fixed blocks into an already allocated output slice.
    pub fn process_blocks(&mut self, output: &mut [f32]) -> Result<(), AudioError> {
        let block_samples =
            usize::from(self.request.channels).saturating_mul(self.request.block_size as usize);
        if block_samples == 0 || !output.len().is_multiple_of(block_samples) {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                "output length must be a whole number of NullBackend blocks",
            ));
        }
        for block in output.chunks_exact_mut(block_samples) {
            (self.callback)(block);
        }
        Ok(())
    }
}

impl AudioOutputStream for NullOutputStream {
    fn start(&self) -> Result<(), AudioError> {
        Ok(())
    }

    fn stop(&self) -> Result<(), AudioError> {
        Ok(())
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        let timing = self.timing.summary();
        if timing.total_measurement_count == self.last_timing_measurement_count {
            Vec::new()
        } else {
            self.last_timing_measurement_count = timing.total_measurement_count;
            vec![BackendEvent::CallbackTiming(timing)]
        }
    }
}

impl AudioBackendAdapter for NullBackend {
    type Stream = NullOutputStream;

    fn enumerate_devices(&mut self) -> Result<Vec<DeviceInfo>, AudioError> {
        Ok(Vec::new())
    }

    fn query_capabilities(
        &mut self,
        _device_id: Option<&str>,
    ) -> Result<BackendCapabilities, AudioError> {
        Ok(BackendCapabilities {
            device: DeviceInfo {
                id: "null".to_owned(),
                name: "Null manual backend".to_owned(),
                is_default_output: true,
                max_output_channels: None,
            },
            sample_formats: vec![AudioSampleFormat::F32],
            buffer_sizes: vec![SupportedBufferSize::Range {
                min: 1,
                max: u32::MAX,
            }],
            default_sample_rate: None,
            exclusive_mode: CapabilitySupport::Unsupported,
            shared_mode: CapabilitySupport::Supported,
            realtime_priority: CapabilitySupport::Unsupported,
        })
    }

    fn open_output(
        &mut self,
        request: StreamRequest,
        callback: RtCallback,
    ) -> Result<Self::Stream, AudioError> {
        if request.channels == 0 || request.block_size == 0 || request.sample_rate == 0 {
            return Err(AudioError::new(
                super::AudioErrorKind::UnsupportedConfiguration,
                "sample rate, channels, and block size must be non-zero",
            ));
        }
        Ok(NullOutputStream {
            request,
            callback,
            timing: CallbackTimingProbe::new_arrival_intervals(),
            last_timing_measurement_count: 0,
        })
    }

    fn poll_events(&mut self) -> Result<Vec<BackendEvent>, AudioError> {
        Ok(std::mem::take(&mut self.events))
    }
}
