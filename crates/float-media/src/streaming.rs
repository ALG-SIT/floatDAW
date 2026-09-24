//! Mapped proxy with a Service-owned read-ahead worker and lock-free RT reads.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::MediaError;

const EMPTY_TAG: u64 = u64::MAX;

/// Read-only mapped f32 WAV proxy and its fixed-size prefetch ring.
#[derive(Debug)]
pub struct StreamingProxy {
    inner: Arc<StreamingInner>,
}

#[derive(Debug)]
struct StreamingInner {
    mapping: mmap_guard::FileData,
    data_offset: usize,
    sample_count: usize,
    channels: u16,
    sample_rate: u32,
    capacity_frames: usize,
    tags: Box<[AtomicU64]>,
    samples: Box<[AtomicU32]>,
    requested_frame: AtomicU64,
    underruns: AtomicU64,
    stop: AtomicBool,
}

impl StreamingProxy {
    /// Maps a PCM f32 WAV and starts its dedicated read-ahead worker.
    ///
    /// Fails when the sample data is not 4-byte aligned in the file, because such data
    /// cannot be read in place as `f32`; see [`crate::load_wav_buffer`] for a fallback.
    pub fn open(path: &Path, capacity_frames: usize) -> Result<Self, MediaError> {
        Self::open_if_aligned(path, capacity_frames)?
            .ok_or_else(|| MediaError::Decode("proxy sample data is not 4-byte aligned".to_owned()))
    }

    /// Like [`Self::open`], but returns `Ok(None)` for a well-formed proxy whose sample
    /// data cannot be viewed in place as `f32`.
    ///
    /// Without this check such a file would report its full frame count while every read
    /// of the mapped samples came back empty: silent playback, and out-of-bounds panics in
    /// consumers that trust `frames()`, such as the peak builder.
    pub(crate) fn open_if_aligned(
        path: &Path,
        capacity_frames: usize,
    ) -> Result<Option<Self>, MediaError> {
        let mapping = mmap_guard::map_file(path).map_err(|source| MediaError::Io {
            operation: "memory-map proxy",
            path: path.to_path_buf(),
            source,
        })?;
        let (channels, sample_rate, data_offset, data_len) = parse_f32_wav(&mapping)?;
        let payload = &mapping[data_offset..data_offset + data_len];
        if bytemuck::try_cast_slice::<u8, f32>(payload).is_err() {
            return Ok(None);
        }
        let sample_count = data_len / size_of::<f32>();
        let capacity_frames = capacity_frames.max(256);
        let inner = Arc::new(StreamingInner {
            mapping,
            data_offset,
            sample_count,
            channels,
            sample_rate,
            capacity_frames,
            tags: (0..capacity_frames)
                .map(|_| AtomicU64::new(EMPTY_TAG))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            samples: (0..capacity_frames.saturating_mul(usize::from(channels)))
                .map(|_| AtomicU32::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            requested_frame: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        prefetch(&inner, 0);
        let worker = Arc::downgrade(&inner);
        let worker_path = path.to_path_buf();
        std::thread::Builder::new()
            .name("float-proxy-prefetch".to_owned())
            .spawn(move || prefetch_loop(worker))
            .map_err(|source| MediaError::Io {
                operation: "spawn proxy prefetch worker",
                path: worker_path,
                source,
            })?;
        Ok(Some(Self { inner }))
    }

    /// Returns one sample from the fixed atomic ring.
    pub fn sample_at(&self, frame: u64, channel: usize) -> f32 {
        self.inner.requested_frame.store(frame, Ordering::Release);
        if channel >= usize::from(self.inner.channels) {
            return 0.0;
        }
        let slot = frame as usize % self.inner.capacity_frames;
        if self.inner.tags[slot].load(Ordering::Acquire) != frame {
            self.inner.underruns.fetch_add(1, Ordering::Relaxed);
            return 0.0;
        }
        let index = slot * usize::from(self.inner.channels) + channel;
        f32::from_bits(self.inner.samples[index].load(Ordering::Relaxed))
    }

    /// Returns all mapped samples for non-RT analysis and peak generation.
    pub fn mapped_samples(&self) -> &[f32] {
        let bytes = &self.inner.mapping
            [self.inner.data_offset..self.inner.data_offset + self.inner.sample_count * 4];
        bytemuck::try_cast_slice(bytes).unwrap_or(&[])
    }

    /// Returns the channel count.
    pub fn channels(&self) -> u16 {
        self.inner.channels
    }

    /// Returns the project proxy rate.
    pub fn sample_rate(&self) -> u32 {
        self.inner.sample_rate
    }

    /// Returns total mapped frames.
    pub fn frames(&self) -> u64 {
        (self.inner.sample_count / usize::from(self.inner.channels)) as u64
    }

    /// Returns RT misses observed since opening.
    pub fn underruns(&self) -> u64 {
        self.inner.underruns.load(Ordering::Relaxed)
    }
}

impl Drop for StreamingProxy {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Release);
    }
}

fn prefetch_loop(inner: Weak<StreamingInner>) {
    while let Some(inner) = inner.upgrade() {
        if inner.stop.load(Ordering::Acquire) {
            break;
        }
        let requested = inner.requested_frame.load(Ordering::Acquire);
        prefetch(&inner, requested);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn prefetch(inner: &StreamingInner, start_frame: u64) {
    let channels = usize::from(inner.channels);
    let bytes = &inner.mapping[inner.data_offset..inner.data_offset + inner.sample_count * 4];
    let mapped = bytemuck::try_cast_slice::<u8, f32>(bytes).unwrap_or(&[]);
    let total_frames = mapped.len() / channels;
    let start = (start_frame as usize).min(total_frames);
    let end = start
        .saturating_add(inner.capacity_frames)
        .min(total_frames);
    for frame in start..end {
        let slot = frame % inner.capacity_frames;
        for channel in 0..channels {
            let value = mapped[frame * channels + channel];
            inner.samples[slot * channels + channel].store(value.to_bits(), Ordering::Relaxed);
        }
        inner.tags[slot].store(frame as u64, Ordering::Release);
    }
}

fn parse_f32_wav(bytes: &[u8]) -> Result<(u16, u32, usize, usize), MediaError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(MediaError::UnsupportedFormat(
            Path::new("proxy").to_path_buf(),
        ));
    }
    let mut cursor = 12usize;
    let mut format = None;
    let mut data = None;
    while cursor.saturating_add(8) <= bytes.len() {
        let id = &bytes[cursor..cursor + 4];
        let len = u32::from_le_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
        let body = cursor + 8;
        let end = body.saturating_add(len).min(bytes.len());
        if id == b"fmt " && end.saturating_sub(body) >= 16 {
            let raw_format = u16::from_le_bytes(bytes[body..body + 2].try_into().unwrap());
            let audio_format = if raw_format == 0xfffe && end.saturating_sub(body) >= 26 {
                u16::from_le_bytes(bytes[body + 24..body + 26].try_into().unwrap())
            } else {
                raw_format
            };
            format = Some((
                audio_format,
                u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap()),
                u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap()),
                u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap()),
            ));
        } else if id == b"data" {
            data = Some((body, end - body));
        }
        cursor = body.saturating_add(len).saturating_add(len % 2);
    }
    let Some((3, channels, sample_rate, 32)) = format else {
        return Err(MediaError::Decode(
            "proxy must be IEEE f32 PCM WAV".to_owned(),
        ));
    };
    let Some((offset, len)) = data else {
        return Err(MediaError::Decode("proxy WAV has no data chunk".to_owned()));
    };
    if channels == 0 || sample_rate == 0 || len % (usize::from(channels) * 4) != 0 {
        return Err(MediaError::InvalidAudioLayout);
    }
    Ok((channels, sample_rate, offset, len))
}
