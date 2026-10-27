//! Device capture metadata and timestamp-to-presentation mapping primitives.

use serde::{Deserialize, Serialize};

/// Confidence attached to the timestamp supplied by an input backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimestampQuality {
    /// Timestamp came from the ADC/device clock.
    Adc,
    /// Backend supplied a timestamp estimate.
    Estimated,
    /// No clock timestamp was available.
    Unavailable,
}

/// Why a frame interval has no retained samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureGapReason {
    /// Samples were rejected because the bounded sample ring was full.
    RingOverrun,
    /// The final frame watermark extends beyond the last retained frame.
    TrailingOverrun,
    /// The backend reported a missing interval before this callback.
    ExplicitBackendGap,
}

/// Missing frame interval in the take's absolute capture-frame coordinate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureGap {
    /// First absent frame.
    pub start_frame: u64,
    /// Number of absent frames.
    pub frames: u64,
    /// Source of the known or inferred gap.
    pub reason: CaptureGapReason,
}

/// Fixed metadata for one callback block. Audio remains in the bounded sample ring.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureBlockMetadata {
    /// Session id.
    pub session_id: String,
    /// Stream epoch.
    pub stream_epoch: u64,
    /// Transport epoch.
    pub transport_epoch: u64,
    /// Capture frame start.
    pub capture_frame_start: u64,
    /// Frames.
    pub frames: u32,
    /// Channels.
    pub channels: u16,
    /// Adc monotonic ns.
    pub adc_monotonic_ns: Option<u64>,
    /// Timestamp quality.
    pub timestamp_quality: TimestampQuality,
    /// Device config revision.
    pub device_config_revision: u64,
    /// Calibration revision.
    pub calibration_revision: u64,
    /// Missing frames before.
    pub missing_frames_before: u64,
    /// Overrun flags.
    pub overrun_flags: u32,
}

impl CaptureBlockMetadata {
    /// Metadata synthesized for the compatibility callback; timing is explicitly unavailable.
    pub fn legacy(frame_start: u64, frames: u32, channels: u16) -> Self {
        Self {
            session_id: String::new(),
            stream_epoch: 0,
            transport_epoch: 0,
            capture_frame_start: frame_start,
            frames,
            channels,
            adc_monotonic_ns: None,
            timestamp_quality: TimestampQuality::Unavailable,
            device_config_revision: 0,
            calibration_revision: 0,
            missing_frames_before: 0,
            overrun_flags: 0,
        }
    }

    /// Validates frame geometry and timestamp claims.
    pub fn validate(&self) -> Result<(), ClockError> {
        if self.frames == 0 || self.channels == 0 || self.channels > 2 {
            return Err(ClockError::InvalidBlock);
        }
        if (self.timestamp_quality == TimestampQuality::Unavailable)
            != self.adc_monotonic_ns.is_none()
        {
            return Err(ClockError::TimestampQualityMismatch);
        }
        self.capture_frame_start
            .checked_add(u64::from(self.frames))
            .ok_or(ClockError::Overflow)?;
        Ok(())
    }
}

/// Timestamp mapping failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockError {
    /// Block dimensions are invalid.
    InvalidBlock,
    /// Timestamp availability conflicts with quality.
    TimestampQualityMismatch,
    /// Stream epoch does not match the mapper.
    EpochMismatch,
    /// Checked time arithmetic overflowed.
    Overflow,
    /// Invalid rate or observation was rejected.
    InvalidObservation,
    /// Observation timestamp or frame position moved backwards.
    NonMonotonic,
}

/// Calibrated affine mapping from monotonic nanoseconds to presentation frames.
/// Drift is represented by `frames_per_ns`; fixed residual calibration is applied once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockMapper {
    /// Epoch.
    pub epoch: u64,
    /// Origin ns.
    pub origin_ns: u64,
    /// Presentation content frame obtained from the caller's inverse presentation map.
    /// Driver input latency and output PDC already represented in that map must not be subtracted again.
    pub origin_frame: i64,
    /// Frames per ns.
    pub frames_per_ns: f64,
    /// Fixed residual calibration in timeline frames, applied exactly once after clock mapping.
    pub residual_calibration_frames: i64,
}

/// Quality of the bounded timestamp/frame rate estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockEstimateQuality {
    /// Fewer than two valid observations are available.
    Calibrating,
    /// A rate and offset are fitted from the bounded anchor window.
    Estimated,
    /// An observation began a new stream epoch.
    Discontinuous,
}

/// Result preserves both the uncalibrated and corrected timeline position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappedPosition {
    /// Projected timeline frame before calibration residual.
    pub raw_frame: i64,
    /// Projected timeline frame after calibration residual.
    pub corrected_frame: i64,
}

/// Bounded non-RT affine clock estimator. Residual calibration is not fitted as drift.
#[derive(Clone, Debug)]
pub struct ClockEstimator {
    capacity: usize,
    anchors: VecDeque<(u64, i64)>,
    /// Stream epoch.
    pub stream_epoch: u64,
    /// Frames per ns.
    pub frames_per_ns: f64,
    /// Offset frames.
    pub offset_frames: f64,
    /// Quality.
    pub quality: ClockEstimateQuality,
    /// Calibration residual frames.
    pub calibration_residual_frames: i64,
}

use std::collections::VecDeque;

impl ClockEstimator {
    /// Creates an estimator with a bounded anchor window and the nominal device rate.
    pub fn new(
        capacity: usize,
        nominal_frames_per_ns: f64,
        residual_frames: i64,
    ) -> Result<Self, ClockError> {
        if capacity < 2 || !nominal_frames_per_ns.is_finite() || nominal_frames_per_ns <= 0.0 {
            return Err(ClockError::InvalidObservation);
        }
        Ok(Self {
            capacity,
            anchors: VecDeque::with_capacity(capacity),
            stream_epoch: 0,
            frames_per_ns: nominal_frames_per_ns,
            offset_frames: 0.0,
            quality: ClockEstimateQuality::Calibrating,
            calibration_residual_frames: residual_frames,
        })
    }

    /// Adds a timestamp/frame anchor. Discontinuities start a fresh epoch and anchor window.
    pub fn observe(
        &mut self,
        timestamp_ns: u64,
        frame: i64,
        device_restart: bool,
    ) -> Result<(), ClockError> {
        let mut discontinuity = device_restart;
        if let Some(&(last_ns, last_frame)) = self.anchors.back() {
            if timestamp_ns <= last_ns || frame <= last_frame {
                discontinuity = true;
            } else {
                let rate = (i128::from(frame) - i128::from(last_frame)) as f64
                    / (timestamp_ns - last_ns) as f64;
                if !rate.is_finite() || rate <= 0.0 {
                    return Err(ClockError::InvalidObservation);
                }
                if (rate / self.frames_per_ns - 1.0).abs() > 0.05 {
                    discontinuity = true;
                }
            }
        }
        if discontinuity {
            self.stream_epoch = self.stream_epoch.saturating_add(1);
            self.anchors.clear();
            self.quality = ClockEstimateQuality::Discontinuous;
        }
        if self.anchors.len() == self.capacity {
            self.anchors.pop_front();
        }
        if self.anchors.is_empty() {
            self.offset_frames = frame as f64 - timestamp_ns as f64 * self.frames_per_ns;
        }
        self.anchors.push_back((timestamp_ns, frame));
        if self.anchors.len() >= 2 {
            let (t0, f0) = self.anchors[0];
            let (tn, fn_) = *self.anchors.back().unwrap();
            let rate = (i128::from(fn_) - i128::from(f0)) as f64 / (tn - t0) as f64;
            if !rate.is_finite() || rate <= 0.0 {
                return Err(ClockError::InvalidObservation);
            }
            self.frames_per_ns = rate;
            self.offset_frames = f0 as f64 - t0 as f64 * rate;
            self.quality = ClockEstimateQuality::Estimated;
        }
        Ok(())
    }

    /// Projects raw timestamp position and applies the independent fixed calibration residual.
    pub fn map_position(&self, timestamp_ns: u64) -> Result<MappedPosition, ClockError> {
        let raw = timestamp_ns as f64 * self.frames_per_ns + self.offset_frames;
        if !raw.is_finite() || raw < i64::MIN as f64 || raw > i64::MAX as f64 {
            return Err(ClockError::Overflow);
        }
        let raw_frame = raw.round() as i64;
        let corrected_frame = raw_frame
            .checked_sub(self.calibration_residual_frames)
            .ok_or(ClockError::Overflow)?;
        Ok(MappedPosition {
            raw_frame,
            corrected_frame,
        })
    }
}

impl ClockMapper {
    /// Maps one timestamp through the affine clock and fixed residual calibration.
    pub fn map(&self, epoch: u64, adc_ns: u64) -> Result<i64, ClockError> {
        if epoch != self.epoch {
            return Err(ClockError::EpochMismatch);
        }
        if !self.frames_per_ns.is_finite() || self.frames_per_ns <= 0.0 {
            return Err(ClockError::InvalidObservation);
        }
        let delta = i128::from(adc_ns) - i128::from(self.origin_ns);
        let mapped = (delta as f64) * self.frames_per_ns;
        if !mapped.is_finite() || mapped < i64::MIN as f64 || mapped > i64::MAX as f64 {
            return Err(ClockError::Overflow);
        }
        let raw = i128::from(self.origin_frame) + mapped.round() as i128;
        let corrected = raw - i128::from(self.residual_calibration_frames);
        i64::try_from(corrected).map_err(|_| ClockError::Overflow)
    }

    /// A timestamp discontinuity begins a new stream epoch; drift does not absorb jumps.
    pub fn detect_jump(
        &self,
        previous_ns: u64,
        next_ns: u64,
        expected_frames: u64,
        tolerance_frames: u64,
    ) -> bool {
        if next_ns < previous_ns {
            return true;
        }
        let actual = (next_ns - previous_ns) as f64 * self.frames_per_ns;
        !actual.is_finite() || (actual - expected_frames as f64).abs() > tolerance_frames as f64
    }
}
