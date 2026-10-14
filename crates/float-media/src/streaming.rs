//! Mapped proxy with a Service-owned read-ahead worker and lock-free RT reads.

use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::MediaError;

const EMPTY_TAG: u64 = u64::MAX;
const NO_REQUEST: u64 = u64::MAX;

/// Read-only mapped f32 WAV proxy and its fixed-size prefetch ring.
#[derive(Debug)]
pub struct StreamingProxy {
    inner: Arc<StreamingInner>,
}

/// A clip-local read-ahead window over a shared mapped proxy.
#[derive(Debug, Clone)]
pub struct StreamingCursor {
    inner: Arc<StreamingCursorInner>,
}

#[derive(Debug)]
struct StreamingCursorInner {
    source: Arc<StreamingInner>,
    tags: Box<[AtomicU64]>,
    samples: Box<[AtomicU32]>,
    requested_frame: AtomicU64,
    window_start: AtomicU64,
    underruns: AtomicU64,
    reversed: bool,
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
    window_start: AtomicU64,
    underruns: AtomicU64,
    cursors: Mutex<Vec<Weak<StreamingCursorInner>>>,
}

impl StreamingProxy {
    /// Maps a PCM f32 WAV and starts its dedicated read-ahead worker.
    pub fn open(path: &Path, capacity_frames: usize) -> Result<Self, MediaError> {
        let mapping = mmap_guard::map_file(path).map_err(|source| MediaError::Io {
            operation: "memory-map proxy",
            path: path.to_path_buf(),
            source,
        })?;
        let (channels, sample_rate, data_offset, data_len) = parse_f32_wav(&mapping)?;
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
            requested_frame: AtomicU64::new(NO_REQUEST),
            window_start: AtomicU64::new(NO_REQUEST),
            underruns: AtomicU64::new(0),
            cursors: Mutex::new(Vec::new()),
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
        Ok(Self { inner })
    }

    /// Returns one sample from the fixed atomic ring.
    pub fn sample_at(&self, frame: u64, channel: usize) -> f32 {
        request_if_outside_window(
            &self.inner.requested_frame,
            self.inner.window_start.load(Ordering::Acquire),
            self.inner.capacity_frames,
            frame,
            false,
        );
        if channel >= usize::from(self.inner.channels) {
            return 0.0;
        }
        let slot = frame as usize % self.inner.capacity_frames;
        if self.inner.tags[slot].load(Ordering::Acquire) != frame {
            self.inner.underruns.fetch_add(1, Ordering::Relaxed);
            return 0.0;
        }
        let index = slot * usize::from(self.inner.channels) + channel;
        let bits = self.inner.samples[index].load(Ordering::Relaxed);
        if self.inner.tags[slot].load(Ordering::Acquire) != frame {
            self.inner.underruns.fetch_add(1, Ordering::Relaxed);
            return 0.0;
        }
        f32::from_bits(bits)
    }

    /// Creates an independent prefetch cursor for one compiled clip.
    pub fn cursor(
        &self,
        initial_frame: u64,
        reversed: bool,
    ) -> Result<StreamingCursor, MediaError> {
        let inner = Arc::new(StreamingCursorInner {
            source: Arc::clone(&self.inner),
            tags: (0..self.inner.capacity_frames)
                .map(|_| AtomicU64::new(EMPTY_TAG))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            samples: (0..self
                .inner
                .capacity_frames
                .saturating_mul(usize::from(self.inner.channels)))
                .map(|_| AtomicU32::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            requested_frame: AtomicU64::new(NO_REQUEST),
            window_start: AtomicU64::new(NO_REQUEST),
            underruns: AtomicU64::new(0),
            reversed,
        });
        prefetch_cursor(&inner, cursor_window_start(&inner, initial_frame));
        if let Ok(mut cursors) = self.inner.cursors.lock() {
            cursors.push(Arc::downgrade(&inner));
        }
        Ok(StreamingCursor { inner })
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

impl StreamingCursor {
    /// Reads one sample from this clip's independent atomic ring.
    pub fn sample_at(&self, frame: u64, channel: usize) -> f32 {
        let inner = &self.inner;
        request_if_outside_window(
            &inner.requested_frame,
            inner.window_start.load(Ordering::Acquire),
            inner.source.capacity_frames,
            frame,
            inner.reversed,
        );
        let source = &inner.source;
        if channel >= usize::from(source.channels) {
            return 0.0;
        }
        let slot = frame as usize % source.capacity_frames;
        if inner.tags[slot].load(Ordering::Acquire) != frame {
            inner.underruns.fetch_add(1, Ordering::Relaxed);
            source.underruns.fetch_add(1, Ordering::Relaxed);
            return 0.0;
        }
        let index = slot * usize::from(source.channels) + channel;
        let bits = inner.samples[index].load(Ordering::Relaxed);
        if inner.tags[slot].load(Ordering::Acquire) != frame {
            inner.underruns.fetch_add(1, Ordering::Relaxed);
            source.underruns.fetch_add(1, Ordering::Relaxed);
            return 0.0;
        }
        f32::from_bits(bits)
    }

    /// Returns misses observed by this clip-local read-ahead window.
    pub fn underruns(&self) -> u64 {
        self.inner.underruns.load(Ordering::Relaxed)
    }
}

fn prefetch_loop(inner: Weak<StreamingInner>) {
    while let Some(inner) = inner.upgrade() {
        let requested = inner.requested_frame.swap(NO_REQUEST, Ordering::AcqRel);
        if requested != NO_REQUEST {
            // Center the window around the requested frame so a reverse-moving
            // playhead remains covered as well as a forward-moving one.
            let half = (inner.capacity_frames / 2) as u64;
            prefetch(&inner, requested.saturating_sub(half));
        }
        if let Ok(mut cursors) = inner.cursors.lock() {
            cursors.retain(|cursor| {
                let Some(cursor) = cursor.upgrade() else {
                    return false;
                };
                let requested = cursor.requested_frame.swap(NO_REQUEST, Ordering::AcqRel);
                if requested != NO_REQUEST {
                    prefetch_cursor(&cursor, cursor_window_start(&cursor, requested));
                }
                true
            });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn cursor_window_start(cursor: &StreamingCursorInner, requested: u64) -> u64 {
    if cursor.reversed {
        requested.saturating_sub(cursor.source.capacity_frames.saturating_sub(1) as u64)
    } else {
        requested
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
        let tag = &inner.tags[slot];
        if tag.load(Ordering::Acquire) == frame as u64 {
            continue;
        }
        // Hide a stale frame before replacing its samples, so an RT reader
        // cannot mistake a partially updated slot for the old frame.
        tag.store(EMPTY_TAG, Ordering::Release);
        for channel in 0..channels {
            let value = mapped[frame * channels + channel];
            inner.samples[slot * channels + channel].store(value.to_bits(), Ordering::Relaxed);
        }
        tag.store(frame as u64, Ordering::Release);
    }
    inner.window_start.store(start as u64, Ordering::Release);
}

fn prefetch_cursor(inner: &StreamingCursorInner, start_frame: u64) {
    let source = &inner.source;
    let channels = usize::from(source.channels);
    let bytes = &source.mapping[source.data_offset..source.data_offset + source.sample_count * 4];
    let mapped = bytemuck::try_cast_slice::<u8, f32>(bytes).unwrap_or(&[]);
    let total_frames = mapped.len() / channels;
    let start = (start_frame as usize).min(total_frames);
    let end = start
        .saturating_add(source.capacity_frames)
        .min(total_frames);
    for frame in start..end {
        let slot = frame % source.capacity_frames;
        let tag = &inner.tags[slot];
        if tag.load(Ordering::Acquire) == frame as u64 {
            continue;
        }
        tag.store(EMPTY_TAG, Ordering::Release);
        for channel in 0..channels {
            inner.samples[slot * channels + channel].store(
                mapped[frame * channels + channel].to_bits(),
                Ordering::Relaxed,
            );
        }
        tag.store(frame as u64, Ordering::Release);
    }
    inner.window_start.store(start as u64, Ordering::Release);
}

fn request_if_outside_window(
    request: &AtomicU64,
    start: u64,
    capacity: usize,
    frame: u64,
    reversed: bool,
) {
    let end = start.saturating_add(capacity as u64);
    if start == NO_REQUEST
        || frame < start
        || frame >= end
        || (reversed && start > 0 && frame.saturating_sub(start) < (capacity / 8) as u64)
        || (!reversed && end.saturating_sub(frame) < (capacity / 8) as u64)
    {
        request.store(frame, Ordering::Release);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_reverse_loop_stays_resident_without_refill_requests() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("short.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for frame in 0..128 {
            writer.write_sample(frame as f32 / 128.0).unwrap();
        }
        writer.finalize().unwrap();
        let proxy = StreamingProxy::open(&path, 256).unwrap();
        let cursor = proxy.cursor(127, true).unwrap();
        // Keep the worker from consuming requests so every read proves it leaves
        // the resident source idle, rather than observing a timing-dependent gap.
        proxy.inner.cursors.lock().unwrap().clear();
        for _ in 0..8 {
            for frame in (0..128).rev() {
                assert_eq!(cursor.sample_at(frame, 0), frame as f32 / 128.0);
                assert_eq!(
                    cursor.inner.requested_frame.load(Ordering::Acquire),
                    NO_REQUEST
                );
            }
        }
        assert_eq!(cursor.underruns(), 0);
        let request = AtomicU64::new(NO_REQUEST);
        request_if_outside_window(&request, 256, 256, 256, true);
        assert_eq!(
            request.load(Ordering::Acquire),
            256,
            "a lower edge above the source origin still needs reverse read-ahead"
        );
    }
}
