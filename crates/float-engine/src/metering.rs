//! Lock-free RT capture and Service-side master-meter analysis.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use realfft::{RealFftPlanner, RealToComplex};
use serde::{Deserialize, Serialize};

use float_core::InstanceId;

/// Fixed FFT size exposed by the master spectrum meter.
pub const MASTER_SPECTRUM_FFT_SIZE: usize = 2_048;
const ENERGY_RING_CAPACITY: usize = 1_024;
const LUFS_FLOOR: f64 = -120.0;
const TRUE_PEAK_RADIUS: isize = 16;
const INTEGRATED_BIN_MIN_LUFS: f64 = -70.0;
const INTEGRATED_BIN_MAX_LUFS: f64 = 20.0;
const INTEGRATED_BIN_WIDTH_LU: f64 = 0.05;
const INTEGRATED_BIN_COUNT: usize =
    ((INTEGRATED_BIN_MAX_LUFS - INTEGRATED_BIN_MIN_LUFS) / INTEGRATED_BIN_WIDTH_LU) as usize + 1;

/// Master loudness and true-peak values calculated outside the RT callback.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterMeterSnapshot {
    /// 400 ms BS.1770 K-weighted loudness, in LUFS.
    pub lufs_m: f32,
    /// Three-second BS.1770 K-weighted loudness, in LUFS.
    pub lufs_s: f32,
    /// Absolute- and relative-gated BS.1770 integrated loudness, in LUFS.
    pub lufs_i: f32,
    /// Four-times oversampled peak estimate, in dBTP.
    pub true_peak_db: f32,
}

impl Default for MasterMeterSnapshot {
    fn default() -> Self {
        Self {
            lufs_m: LUFS_FLOOR as f32,
            lufs_s: LUFS_FLOOR as f32,
            lufs_i: LUFS_FLOOR as f32,
            true_peak_db: LUFS_FLOOR as f32,
        }
    }
}

/// Fixed-bin master spectrum calculated outside the RT callback.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterSpectrumSnapshot {
    /// Project sample rate used to map bins to frequency.
    pub sample_rate: u32,
    /// Number of time-domain samples in the FFT.
    pub fft_size: usize,
    /// Frequency spacing between adjacent bins.
    pub bin_hz: f32,
    /// Hann-windowed amplitude magnitudes in dBFS, from DC through Nyquist.
    pub magnitudes_db: Vec<f32>,
}

/// Strongest gain reduction applied by one built-in dynamics instance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GainReductionSnapshot {
    /// Stable effect instance identifier.
    pub instance_id: InstanceId,
    /// Positive reduction amount in decibels; zero means unity gain.
    pub gain_reduction_db: f32,
}

#[derive(Clone, Copy)]
struct BiquadCoefficients {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

struct AtomicBiquad {
    coefficients: BiquadCoefficients,
    z1: AtomicU64,
    z2: AtomicU64,
}

impl AtomicBiquad {
    fn new(coefficients: BiquadCoefficients) -> Self {
        Self {
            coefficients,
            z1: AtomicU64::new(0.0_f64.to_bits()),
            z2: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn process(&self, input: f64) -> f64 {
        let coefficients = self.coefficients;
        let z1 = f64::from_bits(self.z1.load(Ordering::Relaxed));
        let z2 = f64::from_bits(self.z2.load(Ordering::Relaxed));
        let output = coefficients.b0 * input + z1;
        let next_z1 = coefficients.b1 * input - coefficients.a1 * output + z2;
        let next_z2 = coefficients.b2 * input - coefficients.a2 * output;
        self.z1
            .store(flush_denormal(next_z1).to_bits(), Ordering::Relaxed);
        self.z2
            .store(flush_denormal(next_z2).to_bits(), Ordering::Relaxed);
        flush_denormal(output)
    }
}

struct KWeightingChannel {
    shelf: AtomicBiquad,
    high_pass: AtomicBiquad,
}

impl KWeightingChannel {
    fn new(sample_rate: u32) -> Self {
        Self {
            shelf: AtomicBiquad::new(high_shelf_coefficients(sample_rate)),
            high_pass: AtomicBiquad::new(high_pass_coefficients(sample_rate)),
        }
    }

    fn process(&self, input: f32) -> f64 {
        self.high_pass.process(self.shelf.process(f64::from(input)))
    }
}

struct EnergySlot {
    sequence: AtomicU64,
    energy: AtomicU64,
}

struct MeterAnalyzer {
    energy_read_sequence: u64,
    energies_100ms: VecDeque<f64>,
    fft: std::sync::Arc<dyn RealToComplex<f32>>,
    fft_input: Vec<f32>,
    fft_output: Vec<realfft::num_complex::Complex32>,
    fft_scratch: Vec<realfft::num_complex::Complex32>,
}

impl MeterAnalyzer {
    fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(MASTER_SPECTRUM_FFT_SIZE);
        let fft_input = fft.make_input_vec();
        let fft_output = fft.make_output_vec();
        let fft_scratch = fft.make_scratch_vec();
        Self {
            energy_read_sequence: 0,
            energies_100ms: VecDeque::with_capacity(30),
            fft,
            fft_input,
            fft_output,
            fft_scratch,
        }
    }
}

/// Preallocated master-output meter shared by one RT writer and Service-side readers.
pub(crate) struct MasterMeter {
    sample_rate: u32,
    frames_per_energy_block: u32,
    filters: [KWeightingChannel; 2],
    energy_sum: AtomicU64,
    energy_frames: AtomicU32,
    energy_write_sequence: AtomicU64,
    energy_ring: Box<[EnergySlot]>,
    integrated_recent: [AtomicU64; 4],
    integrated_epoch: AtomicU64,
    integrated_counts: Box<[AtomicU64]>,
    integrated_sums: Box<[AtomicU64]>,
    sample_write_sequence: AtomicU64,
    sample_ring: Box<[AtomicU64]>,
    true_peak_weights: [[f64; TRUE_PEAK_RADIUS as usize * 2]; 3],
    true_peak_hold_bits: AtomicU32,
    analyzer: Mutex<MeterAnalyzer>,
}

impl MasterMeter {
    pub(crate) fn new(sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        Self {
            sample_rate,
            frames_per_energy_block: (sample_rate / 10).max(1),
            filters: std::array::from_fn(|_| KWeightingChannel::new(sample_rate)),
            energy_sum: AtomicU64::new(0.0_f64.to_bits()),
            energy_frames: AtomicU32::new(0),
            energy_write_sequence: AtomicU64::new(0),
            energy_ring: (0..ENERGY_RING_CAPACITY)
                .map(|_| EnergySlot {
                    sequence: AtomicU64::new(0),
                    energy: AtomicU64::new(0.0_f64.to_bits()),
                })
                .collect(),
            integrated_recent: std::array::from_fn(|_| AtomicU64::new(0.0_f64.to_bits())),
            integrated_epoch: AtomicU64::new(0),
            integrated_counts: (0..INTEGRATED_BIN_COUNT)
                .map(|_| AtomicU64::new(0))
                .collect(),
            integrated_sums: (0..INTEGRATED_BIN_COUNT)
                .map(|_| AtomicU64::new(0.0_f64.to_bits()))
                .collect(),
            sample_write_sequence: AtomicU64::new(0),
            sample_ring: (0..MASTER_SPECTRUM_FFT_SIZE)
                .map(|_| AtomicU64::new(0))
                .collect(),
            true_peak_weights: true_peak_weights(),
            true_peak_hold_bits: AtomicU32::new(0),
            analyzer: Mutex::new(MeterAnalyzer::new()),
        }
    }

    /// Captures final stereo frames using only fixed storage, filtering, and arithmetic.
    pub(crate) fn capture(&self, interleaved: &[f32]) {
        for frame in interleaved.as_chunks::<2>().0 {
            self.capture_frame(frame[0], frame[1]);
        }
    }

    fn capture_frame(&self, left: f32, right: f32) {
        let sample_sequence = self.sample_write_sequence.load(Ordering::Relaxed);
        debug_assert!(self.sample_ring.len().is_power_of_two());
        let sample_index = sample_sequence as usize & (self.sample_ring.len() - 1);
        let packed = u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32);
        self.sample_ring[sample_index].store(packed, Ordering::Relaxed);
        self.capture_true_peak(sample_sequence, left, right);
        self.sample_write_sequence
            .store(sample_sequence.wrapping_add(1), Ordering::Release);

        let weighted_left = self.filters[0].process(left);
        let weighted_right = self.filters[1].process(right);
        let energy = weighted_left * weighted_left + weighted_right * weighted_right;
        let sum = f64::from_bits(self.energy_sum.load(Ordering::Relaxed)) + energy;
        let frames = self.energy_frames.load(Ordering::Relaxed) + 1;
        if frames < self.frames_per_energy_block {
            self.energy_sum.store(sum.to_bits(), Ordering::Relaxed);
            self.energy_frames.store(frames, Ordering::Relaxed);
            return;
        }

        self.energy_sum.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.energy_frames.store(0, Ordering::Relaxed);
        let sequence = self.energy_write_sequence.load(Ordering::Relaxed);
        let slot = &self.energy_ring[sequence as usize % self.energy_ring.len()];
        let block_energy = sum / f64::from(frames);
        slot.energy.store(block_energy.to_bits(), Ordering::Relaxed);
        slot.sequence
            .store(sequence.wrapping_add(1), Ordering::Release);
        self.energy_write_sequence
            .store(sequence.wrapping_add(1), Ordering::Release);
        self.capture_integrated_block(sequence, block_energy);
    }

    pub(crate) fn snapshot(&self) -> MasterMeterSnapshot {
        let mut analyzer = self
            .analyzer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.refresh_energies(&mut analyzer);
        MasterMeterSnapshot {
            lufs_m: window_loudness(analyzer.energies_100ms.make_contiguous(), 4) as f32,
            lufs_s: window_loudness(analyzer.energies_100ms.make_contiguous(), 30) as f32,
            lufs_i: self.integrated_loudness() as f32,
            true_peak_db: amplitude_to_db(f64::from(f32::from_bits(
                self.true_peak_hold_bits.swap(0, Ordering::AcqRel),
            ))) as f32,
        }
    }

    pub(crate) fn spectrum(&self) -> MasterSpectrumSnapshot {
        let samples = self.latest_samples();
        let mut analyzer = self
            .analyzer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let sample_offset = MASTER_SPECTRUM_FFT_SIZE.saturating_sub(samples.len());
        analyzer.fft_input.fill(0.0);
        let denominator = (MASTER_SPECTRUM_FFT_SIZE - 1) as f32;
        for (index, &(left, right)) in samples.iter().enumerate() {
            let window_index = sample_offset + index;
            let window =
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * window_index as f32 / denominator).cos();
            analyzer.fft_input[window_index] = (left + right) * 0.5 * window;
        }
        let MeterAnalyzer {
            fft,
            fft_input,
            fft_output,
            fft_scratch,
            ..
        } = &mut *analyzer;
        fft.process_with_scratch(fft_input, fft_output, fft_scratch)
            .expect("pre-sized master FFT buffers must remain valid");
        let coherent_sum = (MASTER_SPECTRUM_FFT_SIZE as f32 - 1.0) * 0.5;
        let last_bin = analyzer.fft_output.len() - 1;
        let magnitudes_db = analyzer
            .fft_output
            .iter()
            .enumerate()
            .map(|(bin, value)| {
                let scale = if bin == 0 || bin == last_bin {
                    1.0
                } else {
                    2.0
                };
                amplitude_to_db(f64::from(scale * value.norm() / coherent_sum)) as f32
            })
            .collect();
        MasterSpectrumSnapshot {
            sample_rate: self.sample_rate,
            fft_size: MASTER_SPECTRUM_FFT_SIZE,
            bin_hz: self.sample_rate as f32 / MASTER_SPECTRUM_FFT_SIZE as f32,
            magnitudes_db,
        }
    }

    fn refresh_energies(&self, analyzer: &mut MeterAnalyzer) {
        let end = self.energy_write_sequence.load(Ordering::Acquire);
        let oldest = end.saturating_sub(self.energy_ring.len() as u64);
        let mut sequence = analyzer.energy_read_sequence.max(oldest);
        while sequence < end {
            let slot = &self.energy_ring[sequence as usize % self.energy_ring.len()];
            if slot.sequence.load(Ordering::Acquire) == sequence.wrapping_add(1) {
                if analyzer.energies_100ms.len() == 30 {
                    analyzer.energies_100ms.pop_front();
                }
                analyzer
                    .energies_100ms
                    .push_back(f64::from_bits(slot.energy.load(Ordering::Relaxed)));
            }
            sequence = sequence.wrapping_add(1);
        }
        analyzer.energy_read_sequence = end;
    }

    fn capture_integrated_block(&self, sequence: u64, energy: f64) {
        self.integrated_recent[sequence as usize % 4].store(energy.to_bits(), Ordering::Relaxed);
        if sequence < 3 {
            return;
        }
        let block_energy = self
            .integrated_recent
            .iter()
            .map(|slot| f64::from_bits(slot.load(Ordering::Relaxed)))
            .sum::<f64>()
            / 4.0;
        let lufs = energy_to_lufs(block_energy);
        if lufs < INTEGRATED_BIN_MIN_LUFS {
            return;
        }
        let bin = (((lufs.min(INTEGRATED_BIN_MAX_LUFS) - INTEGRATED_BIN_MIN_LUFS)
            / INTEGRATED_BIN_WIDTH_LU)
            .floor() as usize)
            .min(INTEGRATED_BIN_COUNT - 1);
        self.integrated_epoch.fetch_add(1, Ordering::AcqRel);
        let sum = f64::from_bits(self.integrated_sums[bin].load(Ordering::Relaxed));
        self.integrated_sums[bin].store((sum + block_energy).to_bits(), Ordering::Relaxed);
        self.integrated_counts[bin].fetch_add(1, Ordering::Relaxed);
        self.integrated_epoch.fetch_add(1, Ordering::Release);
    }

    fn integrated_loudness(&self) -> f64 {
        for _ in 0..3 {
            let before = self.integrated_epoch.load(Ordering::Acquire);
            if before & 1 != 0 {
                continue;
            }
            let mut absolute_sum = 0.0;
            let mut absolute_count = 0_u64;
            for index in 0..INTEGRATED_BIN_COUNT {
                absolute_sum += f64::from_bits(self.integrated_sums[index].load(Ordering::Relaxed));
                absolute_count = absolute_count
                    .saturating_add(self.integrated_counts[index].load(Ordering::Relaxed));
            }
            if self.integrated_epoch.load(Ordering::Acquire) != before {
                continue;
            }
            if absolute_count == 0 {
                return LUFS_FLOOR;
            }
            let relative_gate_lufs = energy_to_lufs(absolute_sum / absolute_count as f64) - 10.0;
            let first_bin = (((relative_gate_lufs.max(INTEGRATED_BIN_MIN_LUFS)
                - INTEGRATED_BIN_MIN_LUFS)
                / INTEGRATED_BIN_WIDTH_LU)
                .ceil() as usize)
                .min(INTEGRATED_BIN_COUNT - 1);
            let mut gated_sum = 0.0;
            let mut gated_count = 0_u64;
            for index in first_bin..INTEGRATED_BIN_COUNT {
                gated_sum += f64::from_bits(self.integrated_sums[index].load(Ordering::Relaxed));
                gated_count = gated_count
                    .saturating_add(self.integrated_counts[index].load(Ordering::Relaxed));
            }
            if self.integrated_epoch.load(Ordering::Acquire) != before {
                continue;
            }
            return if gated_count == 0 {
                LUFS_FLOOR
            } else {
                energy_to_lufs(gated_sum / gated_count as f64)
            };
        }
        LUFS_FLOOR
    }

    fn capture_true_peak(&self, sequence: u64, left: f32, right: f32) {
        let mut peak = left.abs().max(right.abs());
        if sequence >= (TRUE_PEAK_RADIUS as u64 * 2 - 1) {
            let start = sequence + 1 - TRUE_PEAK_RADIUS as u64 * 2;
            for weights in &self.true_peak_weights {
                let mut values = [0.0_f64; 2];
                let mut weight_sum = 0.0;
                for (offset, weight) in weights.iter().enumerate() {
                    let packed = self.sample_ring
                        [(start as usize + offset) % self.sample_ring.len()]
                    .load(Ordering::Relaxed);
                    values[0] += f64::from(f32::from_bits(packed as u32)) * weight;
                    values[1] += f64::from(f32::from_bits((packed >> 32) as u32)) * weight;
                    weight_sum += weight;
                }
                if weight_sum.abs() > f64::EPSILON {
                    peak = peak.max((values[0] / weight_sum).abs() as f32);
                    peak = peak.max((values[1] / weight_sum).abs() as f32);
                }
            }
        }
        atomic_max_f32(&self.true_peak_hold_bits, peak);
    }

    fn latest_samples(&self) -> Vec<(f32, f32)> {
        for _ in 0..3 {
            let end = self.sample_write_sequence.load(Ordering::Acquire);
            let count = usize::try_from(end.min(self.sample_ring.len() as u64)).unwrap_or(0);
            let start = end.saturating_sub(count as u64);
            let mut samples = Vec::with_capacity(count);
            for sequence in start..end {
                let packed = self.sample_ring[sequence as usize % self.sample_ring.len()]
                    .load(Ordering::Acquire);
                samples.push((
                    f32::from_bits(packed as u32),
                    f32::from_bits((packed >> 32) as u32),
                ));
            }
            if self.sample_write_sequence.load(Ordering::Acquire) == end {
                return samples;
            }
        }
        Vec::new()
    }
}

fn window_loudness(energies: &[f64], blocks: usize) -> f64 {
    if energies.len() < blocks {
        return LUFS_FLOOR;
    }
    energy_to_lufs(mean(&energies[energies.len() - blocks..]))
}

fn true_peak_weights() -> [[f64; TRUE_PEAK_RADIUS as usize * 2]; 3] {
    let radius = TRUE_PEAK_RADIUS;
    std::array::from_fn(|phase_index| {
        let phase = phase_index + 1;
        std::array::from_fn(|offset| {
            let index = -radius + 1 + offset as isize;
            let distance = f64::from(phase as u32) * 0.25 - index as f64;
            let window = 0.5 + 0.5 * (std::f64::consts::PI * distance / radius as f64).cos();
            sinc(distance) * window
        })
    })
}

fn atomic_max_f32(target: &AtomicU32, value: f32) {
    let mut current = target.load(Ordering::Relaxed);
    while value.to_bits() > current {
        match target.compare_exchange_weak(
            current,
            value.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}

fn sinc(value: f64) -> f64 {
    if value.abs() < f64::EPSILON {
        1.0
    } else {
        let angle = std::f64::consts::PI * value;
        angle.sin() / angle
    }
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn energy_to_lufs(energy: f64) -> f64 {
    if energy <= 0.0 {
        LUFS_FLOOR
    } else {
        (-0.691 + 10.0 * energy.log10()).max(LUFS_FLOOR)
    }
}

fn amplitude_to_db(amplitude: f64) -> f64 {
    if amplitude <= 0.0 {
        LUFS_FLOOR
    } else {
        (20.0 * amplitude.log10()).max(LUFS_FLOOR)
    }
}

fn flush_denormal(value: f64) -> f64 {
    if value.abs() < 1.0e-24 { 0.0 } else { value }
}

fn high_shelf_coefficients(sample_rate: u32) -> BiquadCoefficients {
    let gain_db = 3.999_843_853_973_347;
    let frequency = 1_681.974_450_955_533;
    let q = 0.707_175_236_955_419_6;
    let a = 10.0_f64.powf(gain_db / 40.0);
    let omega = 2.0 * std::f64::consts::PI * frequency / f64::from(sample_rate.max(1));
    let cosine = omega.cos();
    let alpha = omega.sin() / (2.0 * q);
    let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
    normalize_biquad(
        a * ((a + 1.0) + (a - 1.0) * cosine + two_sqrt_a_alpha),
        -2.0 * a * ((a - 1.0) + (a + 1.0) * cosine),
        a * ((a + 1.0) + (a - 1.0) * cosine - two_sqrt_a_alpha),
        (a + 1.0) - (a - 1.0) * cosine + two_sqrt_a_alpha,
        2.0 * ((a - 1.0) - (a + 1.0) * cosine),
        (a + 1.0) - (a - 1.0) * cosine - two_sqrt_a_alpha,
    )
}

fn high_pass_coefficients(sample_rate: u32) -> BiquadCoefficients {
    let frequency = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let omega = 2.0 * std::f64::consts::PI * frequency / f64::from(sample_rate.max(1));
    let cosine = omega.cos();
    let alpha = omega.sin() / (2.0 * q);
    normalize_biquad(
        (1.0 + cosine) * 0.5,
        -(1.0 + cosine),
        (1.0 + cosine) * 0.5,
        1.0 + alpha,
        -2.0 * cosine,
        1.0 - alpha,
    )
}

fn normalize_biquad(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> BiquadCoefficients {
    BiquadCoefficients {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn true_peak_is_held_until_the_next_snapshot() {
        let meter = MasterMeter::new(48_000);
        meter.capture(&[1.25, 0.0]);
        for _ in 0..MASTER_SPECTRUM_FFT_SIZE {
            meter.capture(&[0.0, 0.0]);
        }
        assert!(meter.snapshot().true_peak_db > 1.8);
        assert_eq!(meter.snapshot().true_peak_db, LUFS_FLOOR as f32);
    }

    #[test]
    fn integrated_loudness_does_not_depend_on_energy_ring_polling() {
        let meter = MasterMeter::new(48_000);
        let energy = 0.01;
        for sequence in 0..(ENERGY_RING_CAPACITY as u64 * 3) {
            meter.capture_integrated_block(sequence, energy);
        }
        let expected = energy_to_lufs(energy);
        assert!((meter.integrated_loudness() - expected).abs() < 0.001);
    }
}
