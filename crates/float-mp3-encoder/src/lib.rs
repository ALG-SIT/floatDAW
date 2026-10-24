//! Safe wrapper over the LAME MP3 encoder used by Float DAW's MP3 export.
//!
//! Float DAW runs this crate's executable as a separate process so the LGPL
//! library is never linked into the application.

use std::ffi::{c_float, c_int, c_uchar, c_void};
use std::fmt;
use std::ptr::NonNull;

/// Constant bit rate of every export, in kbit/s.
pub const BIT_RATE_KBPS: c_int = 320;

#[allow(non_camel_case_types)]
type lame_t = *mut c_void;

const VBR_OFF: c_int = 0;
const MODE_JOINT_STEREO: c_int = 1;
const MODE_MONO: c_int = 3;
/// LAME's quality scale runs from 0 (best, slowest) to 9; 2 is its recommended
/// high-quality setting.
const ALGORITHM_QUALITY: c_int = 2;

unsafe extern "C" {
    fn lame_init() -> lame_t;
    fn lame_close(gfp: lame_t) -> c_int;
    fn lame_set_in_samplerate(gfp: lame_t, rate: c_int) -> c_int;
    fn lame_set_out_samplerate(gfp: lame_t, rate: c_int) -> c_int;
    fn lame_set_num_channels(gfp: lame_t, channels: c_int) -> c_int;
    fn lame_set_mode(gfp: lame_t, mode: c_int) -> c_int;
    fn lame_set_VBR(gfp: lame_t, mode: c_int) -> c_int;
    fn lame_set_brate(gfp: lame_t, kbps: c_int) -> c_int;
    fn lame_set_quality(gfp: lame_t, quality: c_int) -> c_int;
    fn lame_set_bWriteVbrTag(gfp: lame_t, enabled: c_int) -> c_int;
    fn lame_init_params(gfp: lame_t) -> c_int;
    fn lame_encode_buffer_ieee_float(
        gfp: lame_t,
        left: *const c_float,
        right: *const c_float,
        frames: c_int,
        output: *mut c_uchar,
        output_size: c_int,
    ) -> c_int;
    fn lame_encode_flush(gfp: lame_t, output: *mut c_uchar, output_size: c_int) -> c_int;
    fn lame_get_lametag_frame(gfp: lame_t, buffer: *mut c_uchar, size: usize) -> usize;
}

/// Encoder failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// LAME rejected the sample rate or channel count.
    UnsupportedLayout {
        /// Requested sample rate in Hz.
        sample_rate: u32,
        /// Requested channel count.
        channels: u16,
    },
    /// LAME could not allocate its encoder state.
    OutOfMemory,
    /// LAME returned an error code while encoding.
    Encoder(i32),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLayout {
                sample_rate,
                channels,
            } => write!(
                formatter,
                "MP3 cannot encode {channels} channels at {sample_rate} Hz"
            ),
            Self::OutOfMemory => formatter.write_str("the MP3 encoder could not allocate memory"),
            Self::Encoder(code) => write!(formatter, "the MP3 encoder failed with code {code}"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// CBR 320 kbit/s MP3 encoder with a LAME tag recording delay and padding.
pub struct Encoder {
    handle: NonNull<c_void>,
    channels: usize,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Encoder {
    /// Creates an encoder for 1 or 2 channels at an MPEG sample rate of 48 kHz or lower.
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, EncodeError> {
        let unsupported = EncodeError::UnsupportedLayout {
            sample_rate,
            channels,
        };
        if !matches!(channels, 1 | 2) || sample_rate == 0 || sample_rate > 48_000 {
            return Err(unsupported);
        }
        // SAFETY: `lame_init` has no preconditions and returns null on allocation failure.
        let handle = NonNull::new(unsafe { lame_init() }).ok_or(EncodeError::OutOfMemory)?;
        let encoder = Self {
            handle,
            channels: usize::from(channels),
            left: Vec::new(),
            right: Vec::new(),
        };
        let gfp = encoder.handle.as_ptr();
        let rate = sample_rate as c_int;
        // SAFETY: `gfp` is a live handle from `lame_init` that `Drop` closes exactly once;
        // the setters only store values, which `lame_init_params` validates.
        let status = unsafe {
            lame_set_in_samplerate(gfp, rate);
            lame_set_out_samplerate(gfp, rate);
            lame_set_num_channels(gfp, c_int::from(channels));
            lame_set_mode(
                gfp,
                if channels == 1 {
                    MODE_MONO
                } else {
                    MODE_JOINT_STEREO
                },
            );
            lame_set_VBR(gfp, VBR_OFF);
            lame_set_brate(gfp, BIT_RATE_KBPS);
            lame_set_quality(gfp, ALGORITHM_QUALITY);
            lame_set_bWriteVbrTag(gfp, 1);
            lame_init_params(gfp)
        };
        if status < 0 {
            return Err(unsupported);
        }
        Ok(encoder)
    }

    /// Encodes interleaved samples in `-1.0..=1.0` and appends the MP3 bytes to `output`.
    ///
    /// The first call's output begins with an empty LAME tag frame that
    /// [`Self::lame_tag`] fills in after [`Self::flush`].
    ///
    /// # Panics
    ///
    /// Panics when `interleaved` holds a partial frame.
    pub fn encode(&mut self, interleaved: &[f32], output: &mut Vec<u8>) -> Result<(), EncodeError> {
        assert!(interleaved.len().is_multiple_of(self.channels));
        let frames = interleaved.len() / self.channels;
        if frames == 0 {
            return Ok(());
        }
        self.left.clear();
        self.right.clear();
        if self.channels == 1 {
            self.left.extend_from_slice(interleaved);
        } else {
            for frame in interleaved.as_chunks::<2>().0 {
                self.left.push(frame[0]);
                self.right.push(frame[1]);
            }
        }
        let right = if self.channels == 1 {
            self.left.as_ptr()
        } else {
            self.right.as_ptr()
        };
        // LAME's documented worst case for one call: 1.25 bytes per frame plus 7200.
        let capacity = frames + frames / 4 + 7200;
        let start = output.len();
        output.resize(start + capacity, 0);
        let frame_count = c_int::try_from(frames).map_err(|_| EncodeError::Encoder(-1))?;
        let capacity = c_int::try_from(capacity).map_err(|_| EncodeError::Encoder(-1))?;
        // SAFETY: `left` and `right` each hold `frames` samples (the right pointer repeats
        // the left channel for mono, which LAME ignores), and `output[start..]` has
        // `capacity` writable bytes. LAME reads and writes nothing beyond those bounds.
        let written = unsafe {
            lame_encode_buffer_ieee_float(
                self.handle.as_ptr(),
                self.left.as_ptr(),
                right,
                frame_count,
                output[start..].as_mut_ptr(),
                capacity,
            )
        };
        finish_write(output, start, written)
    }

    /// Flushes the encoder's buffered frames and appends them to `output`.
    pub fn flush(&mut self, output: &mut Vec<u8>) -> Result<(), EncodeError> {
        let capacity = 7200;
        let start = output.len();
        output.resize(start + capacity, 0);
        // SAFETY: `output[start..]` has `capacity` writable bytes, LAME's documented
        // maximum for a flush.
        let written = unsafe {
            lame_encode_flush(
                self.handle.as_ptr(),
                output[start..].as_mut_ptr(),
                capacity as c_int,
            )
        };
        finish_write(output, start, written)
    }

    /// Returns the completed LAME tag frame, which replaces the first frame of the stream.
    ///
    /// Call it after [`Self::flush`]. The frame has the same length as the
    /// placeholder that the first [`Self::encode`] call emitted.
    pub fn lame_tag(&self) -> Vec<u8> {
        let mut tag = vec![0u8; 2880];
        // SAFETY: `tag` has `tag.len()` writable bytes; LAME writes at most that many and
        // returns the required size instead when the buffer is too small.
        let size =
            unsafe { lame_get_lametag_frame(self.handle.as_ptr(), tag.as_mut_ptr(), tag.len()) };
        if size > tag.len() {
            return Vec::new();
        }
        tag.truncate(size);
        tag
    }
}

fn finish_write(output: &mut Vec<u8>, start: usize, written: c_int) -> Result<(), EncodeError> {
    match usize::try_from(written) {
        Ok(written) => {
            output.truncate(start + written);
            Ok(())
        }
        Err(_) => {
            output.truncate(start);
            Err(EncodeError::Encoder(written))
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the handle came from `lame_init` and is closed only here.
        unsafe {
            lame_close(self.handle.as_ptr());
        }
    }
}

// SAFETY: LAME's encoder state has no thread affinity; `Encoder` owns it exclusively.
unsafe impl Send for Encoder {}
