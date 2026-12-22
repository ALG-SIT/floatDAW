//! Display-only envelope built on the disk thread, never the audio callback.
const MAX_BINS: usize = 2048;

pub(super) struct Waveform {
    pub(super) frames: u64,
    pub(super) bin_frames: u64,
    pub(super) peaks: Vec<f32>,
}

impl Waveform {
    pub(super) fn new() -> Self {
        Self {
            frames: 0,
            bin_frames: 256,
            peaks: Vec::with_capacity(MAX_BINS),
        }
    }

    pub(super) fn push(&mut self, frame: &[f32]) {
        if self.frames.is_multiple_of(self.bin_frames) {
            // Preserve the whole take and transients while bounding IPC and memory.
            if self.peaks.len() == MAX_BINS {
                for i in 0..MAX_BINS / 2 {
                    self.peaks[i] = self.peaks[2 * i].max(self.peaks[2 * i + 1]);
                }
                self.peaks.truncate(MAX_BINS / 2);
                self.bin_frames *= 2;
            }
            self.peaks.push(0.0);
        }
        if let Some(peak) = self.peaks.last_mut() {
            for sample in frame {
                if sample.is_finite() {
                    *peak = peak.max(sample.abs());
                }
            }
        }
        self.frames += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_stereo_transients_and_partial_bin_without_growing() {
        let mut wave = Waveform::new();
        wave.push(&[0.0, -0.75]);
        for _ in 1..MAX_BINS * 256 {
            wave.push(&[0.0, 0.0]);
        }
        wave.push(&[0.5, f32::NAN]);
        assert_eq!(wave.frames, (MAX_BINS * 256 + 1) as u64);
        assert_eq!(wave.bin_frames, 512);
        assert_eq!(wave.peaks.len(), MAX_BINS / 2 + 1);
        assert_eq!(wave.peaks[0], 0.75);
        assert_eq!(wave.peaks[1], 0.0);
        assert_eq!(wave.peaks.last(), Some(&0.5));
    }
}
