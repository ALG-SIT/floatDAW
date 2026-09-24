//! v3 §10 Phase 1 peak pyramid: precomputed min/max mip levels for waveform display.
//!
//! The pyramid lives under `cache/peaks/` and may be deleted at any time; it is fully
//! regenerable from the proxy (cache/ invariant, v3 §8).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{MediaBuffer, MediaError};

/// Frames per bin at the finest pyramid level.
pub const PEAK_BASE_BIN: u32 = 256;
/// Project-relative directory for serialized pyramids.
pub const PEAKS_CACHE_DIR: &str = "cache/peaks";
const MAGIC: &[u8; 4] = b"FPK1";

/// One mip level: `bins x channels x (min, max)` interleaved.
#[derive(Clone, Debug, PartialEq)]
struct PeakLevel {
    bin_frames: u64,
    bins: u64,
    /// Layout: bin-major, channel-interleaved `[min, max]` pairs.
    data: Vec<f32>,
}

/// Precomputed multi-resolution min/max peaks for one media proxy.
#[derive(Clone, Debug, PartialEq)]
pub struct PeakPyramid {
    channels: u16,
    frames: u64,
    base_bin: u32,
    levels: Vec<PeakLevel>,
}

impl PeakPyramid {
    /// Builds all levels from an interleaved playback buffer.
    pub fn build(buffer: &MediaBuffer) -> Self {
        Self::build_with_base(buffer, PEAK_BASE_BIN)
    }

    /// Builds all levels with an explicit finest bin size (tests).
    pub fn build_with_base(buffer: &MediaBuffer, base_bin: u32) -> Self {
        let base_bin = base_bin.max(1);
        let channels = usize::from(buffer.channels());
        let frames = buffer.frames();
        let samples = buffer.samples();

        let base_bins = frames.div_ceil(base_bin as usize).max(1);
        let mut base = vec![0.0f32; base_bins * channels * 2];
        for bin in 0..base_bins {
            let start = bin * base_bin as usize;
            let end = ((bin + 1) * base_bin as usize).min(frames);
            for channel in 0..channels {
                let mut min_value = f32::INFINITY;
                let mut max_value = f32::NEG_INFINITY;
                for frame in start..end {
                    let sample = samples[frame * channels + channel];
                    min_value = min_value.min(sample);
                    max_value = max_value.max(sample);
                }
                if min_value == f32::INFINITY {
                    min_value = 0.0;
                    max_value = 0.0;
                }
                let offset = (bin * channels + channel) * 2;
                base[offset] = min_value;
                base[offset + 1] = max_value;
            }
        }

        let mut levels = vec![PeakLevel {
            bin_frames: u64::from(base_bin),
            bins: base_bins as u64,
            data: base,
        }];
        while levels.last().expect("at least base level").bins > 1 {
            let previous = levels.last().expect("at least base level");
            let bins = previous.bins.div_ceil(2);
            let mut data = vec![0.0f32; bins as usize * channels * 2];
            for bin in 0..bins as usize {
                for channel in 0..channels {
                    let left = ((bin * 2) * channels + channel) * 2;
                    let right_bin = bin * 2 + 1;
                    let offset = (bin * channels + channel) * 2;
                    let mut min_value = previous.data[left];
                    let mut max_value = previous.data[left + 1];
                    if (right_bin as u64) < previous.bins {
                        let right = (right_bin * channels + channel) * 2;
                        min_value = min_value.min(previous.data[right]);
                        max_value = max_value.max(previous.data[right + 1]);
                    }
                    data[offset] = min_value;
                    data[offset + 1] = max_value;
                }
            }
            levels.push(PeakLevel {
                bin_frames: previous.bin_frames * 2,
                bins,
                data,
            });
        }

        Self {
            channels: buffer.channels(),
            frames: frames as u64,
            base_bin,
            levels,
        }
    }

    /// Returns the channel count covered by the pyramid.
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Returns total source frames.
    pub const fn frames(&self) -> u64 {
        self.frames
    }

    /// Returns the finest bin size in frames.
    pub const fn base_bin(&self) -> u32 {
        self.base_bin
    }

    /// Returns `(frames_per_bin, bin_count)` for each stored level, finest first.
    pub fn level_layout(&self) -> Vec<(u64, u64)> {
        self.levels
            .iter()
            .map(|level| (level.bin_frames, level.bins))
            .collect()
    }

    /// Returns whether this cache exactly describes the supplied decoded buffer.
    pub fn matches_buffer(&self, buffer: &MediaBuffer) -> bool {
        self.frames == buffer.frames() as u64
            && self.channels == buffer.channels()
            && self.base_bin > 0
            && self.levels.first().is_some_and(|level| {
                level.bin_frames == u64::from(self.base_bin)
                    && level.bins == self.frames.div_ceil(u64::from(self.base_bin)).max(1)
            })
    }

    /// True when a `[start, end)` query at `bins` resolution can be served from the
    /// pyramid (frames-per-bin at or above the base bin size).
    pub fn can_serve(&self, start_frame: u64, end_frame: u64, bins: u32) -> bool {
        if bins == 0 || end_frame <= start_frame {
            return false;
        }
        (end_frame - start_frame) / u64::from(bins) >= u64::from(self.base_bin)
    }

    /// Returns `bins` interleaved `[min, max]` f32 pairs for one channel, choosing the
    /// deepest level that still has at least one source bin per output bin.
    pub fn query(
        &self,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<Vec<f32>> {
        if channel >= self.channels || bins == 0 {
            return None;
        }
        let end_frame = end_frame.min(self.frames);
        if start_frame >= end_frame {
            return Some(vec![0.0; bins as usize * 2]);
        }
        let frames_per_bin = (end_frame - start_frame) / u64::from(bins);
        let level = self
            .levels
            .iter()
            .rev()
            .find(|level| level.bin_frames <= frames_per_bin.max(1))
            .unwrap_or(&self.levels[0]);

        let channels = usize::from(self.channels);
        let channel = usize::from(channel);
        let mut output = Vec::with_capacity(bins as usize * 2);
        for bin in 0..u64::from(bins) {
            let range_start = start_frame + (end_frame - start_frame) * bin / u64::from(bins);
            let range_end = (start_frame + (end_frame - start_frame) * (bin + 1) / u64::from(bins))
                .max(range_start + 1);
            let first = range_start / level.bin_frames;
            let last = (range_end.div_ceil(level.bin_frames)).min(level.bins);
            let mut min_value = f32::INFINITY;
            let mut max_value = f32::NEG_INFINITY;
            for source in first..last.max(first + 1).min(level.bins) {
                let offset = (source as usize * channels + channel) * 2;
                min_value = min_value.min(level.data[offset]);
                max_value = max_value.max(level.data[offset + 1]);
            }
            if min_value == f32::INFINITY {
                min_value = 0.0;
                max_value = 0.0;
            }
            output.push(min_value);
            output.push(max_value);
        }
        Some(output)
    }

    /// Serializes the pyramid into the regenerable `cache/peaks/` format.
    pub fn save(&self, path: &Path) -> Result<(), MediaError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| MediaError::Io {
                operation: "create peaks cache directory",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&u32::from(self.channels).to_le_bytes());
        bytes.extend_from_slice(&self.base_bin.to_le_bytes());
        bytes.extend_from_slice(&self.frames.to_le_bytes());
        bytes.extend_from_slice(&(self.levels.len() as u32).to_le_bytes());
        for level in &self.levels {
            bytes.extend_from_slice(&level.bin_frames.to_le_bytes());
            bytes.extend_from_slice(&level.bins.to_le_bytes());
            for value in &level.data {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        // Write to a unique sibling and publish with one rename. `load` treats any malformed
        // file as a miss and rebuilds, but a torn file that still parses would install wrong
        // peaks; an atomic publish removes that window, and makes concurrent saves of the same
        // content-addressed pyramid safe.
        let temp_path = crate::temp_sibling_path(path);
        let write_result = (|| -> Result<(), MediaError> {
            let mut file = fs::File::create(&temp_path).map_err(|source| MediaError::Io {
                operation: "create peaks cache file",
                path: temp_path.clone(),
                source,
            })?;
            file.write_all(&bytes).map_err(|source| MediaError::Io {
                operation: "write peaks cache file",
                path: temp_path.clone(),
                source,
            })?;
            file.sync_all().map_err(|source| MediaError::Io {
                operation: "flush peaks cache file",
                path: temp_path.clone(),
                source,
            })
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
            return write_result;
        }
        crate::publish_atomically(&temp_path, path)
    }

    /// Loads a serialized pyramid; any inconsistency yields `None` (cache is
    /// disposable and the caller rebuilds from the proxy).
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok()?;
        let mut cursor = 0usize;
        let take = |cursor: &mut usize, len: usize| -> Option<&[u8]> {
            let slice = bytes.get(*cursor..*cursor + len)?;
            *cursor += len;
            Some(slice)
        };
        if take(&mut cursor, 4)? != MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
        if version != 1 {
            return None;
        }
        let channels = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
        let channels = u16::try_from(channels).ok()?;
        let base_bin = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
        let frames = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
        let level_count = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
        // Every capacity below is bounded by the bytes actually present, so a corrupt or
        // hostile header cannot request an allocation the file could never fill (which
        // would panic with a capacity overflow or abort the process on OOM).
        let remaining = |cursor: usize| bytes.len().saturating_sub(cursor);
        if level_count as usize > remaining(cursor) / 16 {
            return None;
        }
        let mut levels = Vec::with_capacity(level_count as usize);
        for _ in 0..level_count {
            let bin_frames = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
            let bins = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
            let value_count = usize::try_from(bins)
                .ok()?
                .checked_mul(usize::from(channels) * 2)?;
            if value_count > remaining(cursor) / 4 {
                return None;
            }
            let mut data = Vec::with_capacity(value_count);
            for _ in 0..value_count {
                data.push(f32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?));
            }
            levels.push(PeakLevel {
                bin_frames,
                bins,
                data,
            });
        }
        if channels == 0
            || frames == 0
            || base_bin == 0
            || levels.is_empty()
            || cursor != bytes.len()
        {
            return None;
        }
        if levels[0].bin_frames != u64::from(base_bin)
            || levels[0].bins != frames.div_ceil(u64::from(base_bin)).max(1)
            || levels.windows(2).any(|pair| {
                pair[1].bin_frames != pair[0].bin_frames.saturating_mul(2)
                    || pair[1].bins != pair[0].bins.div_ceil(2)
            })
        {
            return None;
        }
        Some(Self {
            channels,
            frames,
            base_bin,
            levels,
        })
    }
}

/// Loads a matching disposable cache or rebuilds and atomically replaces it.
pub fn load_or_rebuild_peak_pyramid(
    path: &Path,
    buffer: &MediaBuffer,
) -> Result<PeakPyramid, MediaError> {
    if let Some(pyramid) = PeakPyramid::load(path)
        && pyramid.matches_buffer(buffer)
    {
        return Ok(pyramid);
    }
    let pyramid = PeakPyramid::build(buffer);
    let temporary = path.with_extension("fpk.tmp");
    pyramid.save(&temporary)?;
    fs::rename(&temporary, path).map_err(|source| MediaError::Io {
        operation: "replace peaks cache file",
        path: path.to_path_buf(),
        source,
    })?;
    Ok(pyramid)
}

/// Returns the conventional cache path for one media hash and sample rate.
pub fn peaks_cache_path(project_dir: &Path, hash: &str, sample_rate: u32) -> PathBuf {
    project_dir
        .join(PEAKS_CACHE_DIR)
        .join(format!("{hash}-{sample_rate}.fpk"))
}
