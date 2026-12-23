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
    spectrum: SpectrumFft,
}

impl MeterAnalyzer {
    fn new() -> Self {
        Self {
            energy_read_sequence: 0,
            energies_100ms: VecDeque::with_capacity(30),
            spectrum: SpectrumFft::new(),
        }
    }
}

/// Service-side FFT plan and buffers for one fixed-size spectrum.
struct SpectrumFft {
    fft: std::sync::Arc<dyn RealToComplex<f32>>,
    input: Vec<f32>,
    output: Vec<realfft::num_complex::Complex32>,
    scratch: Vec<realfft::num_complex::Complex32>,
}

impl SpectrumFft {
    fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(MASTER_SPECTRUM_FFT_SIZE);
        Self {
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
        }
    }

    /// Hann-windows the newest mono-summed frames and returns dBFS bin magnitudes.
    fn analyze(&mut self, samples: &[(f32, f32)], sample_rate: u32) -> MasterSpectrumSnapshot {
        let sample_offset = MASTER_SPECTRUM_FFT_SIZE.saturating_sub(samples.len());
        self.input.fill(0.0);
        let denominator = (MASTER_SPECTRUM_FFT_SIZE - 1) as f32;
        for (index, &(left, right)) in samples.iter().enumerate() {
            let window_index = sample_offset + index;
            let window =
                0.5 - 0.5 * (2.0 * std::f32::consts::PI * window_index as f32 / denominator).cos();
            self.input[window_index] = (left + right) * 0.5 * window;
        }
        self.fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .expect("pre-sized spectrum FFT buffers must remain valid");
        let coherent_sum = (MASTER_SPECTRUM_FFT_SIZE as f32 - 1.0) * 0.5;
        let last_bin = self.output.len() - 1;
        let magnitudes_db = self
            .output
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
            sample_rate,
            fft_size: MASTER_SPECTRUM_FFT_SIZE,
            bin_hz: sample_rate as f32 / MASTER_SPECTRUM_FFT_SIZE as f32,
            magnitudes_db,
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
    #[cfg(test)]
    true_peak_ring_loads: AtomicU64,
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
            #[cfg(test)]
            true_peak_ring_loads: AtomicU64::new(0),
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
        analyzer.spectrum.analyze(&samples, self.sample_rate)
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
            // The capture writer owns these slots for this call. Read each
            // stereo tap once into a local window shared by all three phases.
            let mask = self.sample_ring.len() - 1;
            let window: [[f64; 2]; TRUE_PEAK_RADIUS as usize * 2] = std::array::from_fn(|offset| {
                #[cfg(test)]
                self.true_peak_ring_loads.fetch_add(1, Ordering::Relaxed);
                let packed =
                    self.sample_ring[(start as usize + offset) & mask].load(Ordering::Relaxed);
                [
                    f64::from(f32::from_bits(packed as u32)),
                    f64::from(f32::from_bits((packed >> 32) as u32)),
                ]
            });
            for weights in &self.true_peak_weights {
                let mut values = [0.0_f64; 2];
                let mut weight_sum = 0.0;
                for (&[left, right], weight) in window.iter().zip(weights) {
                    values[0] += left * weight;
                    values[1] += right * weight;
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

    fn latest_samples(&self) -> Vec<StereoFrame> {
        read_sample_ring(&self.sample_ring, &self.sample_write_sequence)
    }
}

/// Live levels, gain reduction and spectra for one built-in effect instance.
///
/// Read by detached device editors. `processed_frames` stops advancing while the
/// instance is bypassed or the transport is idle, so a reader can tell a frozen
/// display from a live one without the engine keeping per-reader state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceMeterSnapshot {
    /// Stable effect instance identifier.
    pub instance_id: InstanceId,
    /// Frames this instance processed in the live graph; wraps on overflow.
    pub processed_frames: u64,
    /// Strongest input sample since the previous editor read, in dBFS.
    pub input_peak_db: f32,
    /// Strongest output sample since the previous editor read, in dBFS.
    pub output_peak_db: f32,
    /// Positive gain reduction for dynamics processors; `None` for other devices.
    pub gain_reduction_db: Option<f32>,
    /// Spectrum entering the processor, captured only for spectral devices.
    pub input_spectrum: Option<MasterSpectrumSnapshot>,
    /// Spectrum leaving the processor, captured only for spectral devices.
    pub output_spectrum: Option<MasterSpectrumSnapshot>,
    /// Post-fader drum pad and stereo kit peaks, absent on other processors.
    pub drum_peaks: Option<DrumPeakLevels>,
}

/// Drained drum peak amplitudes in dBFS, in kit and left/right order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DrumPeakLevels {
    /// One maximum of the two channels per pad, before kit gain.
    pub pads_db: [f32; float_dsp::DRUM_PAD_COUNT],
    /// Stereo kit output after master gain.
    pub output_db: [f32; 2],
}

impl DrumPeakLevels {
    pub(crate) fn from_linear(
        (pads, output): ([f32; float_dsp::DRUM_PAD_COUNT], [f32; 2]),
    ) -> Self {
        let db = |peak| amplitude_to_db(f64::from(peak)) as f32;
        Self {
            pads_db: pads.map(db),
            output_db: output.map(db),
        }
    }
}

/// Service-side reader of the gain-reduction peaks drained from a processor.
///
/// A processor only keeps one "strongest reduction since the last take" value.
/// Mixer meters and a detached editor poll independently, so each reader owns a
/// hold here and neither steals the other's peaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GainReductionReader {
    Mixer = 0,
    Editor = 1,
}

/// Preallocated per-instance capture written by the RT thread around `process_frame`.
///
/// RT writes are fixed-size atomic stores only. FFT buffers are planned lazily on
/// the Service thread the first time a spectrum is requested.
pub(crate) struct InstanceMeterTap {
    sample_rate: u32,
    processed_frames: AtomicU64,
    input_peak_bits: AtomicU32,
    output_peak_bits: AtomicU32,
    gain_reduction_holds: [AtomicU32; 2],
    input_ring: Option<Box<[AtomicU64]>>,
    output_ring: Option<Box<[AtomicU64]>>,
    analyzer: Mutex<Option<SpectrumFft>>,
}

impl InstanceMeterTap {
    /// Allocates the requested analyzer rings outside the callback.
    pub(crate) fn new(sample_rate: u32, input_spectrum: bool, output_spectrum: bool) -> Self {
        let ring = || -> Box<[AtomicU64]> {
            (0..MASTER_SPECTRUM_FFT_SIZE)
                .map(|_| AtomicU64::new(0))
                .collect()
        };
        Self {
            sample_rate: sample_rate.max(1),
            processed_frames: AtomicU64::new(0),
            input_peak_bits: AtomicU32::new(0),
            output_peak_bits: AtomicU32::new(0),
            gain_reduction_holds: std::array::from_fn(|_| AtomicU32::new(1.0_f32.to_bits())),
            input_ring: input_spectrum.then(ring),
            output_ring: output_spectrum.then(ring),
            analyzer: Mutex::new(None),
        }
    }

    /// Records one frame before the processor runs. RT-safe.
    pub(crate) fn capture_input(&self, left: f32, right: f32) {
        atomic_max_f32(&self.input_peak_bits, finite_peak(left, right));
        if let Some(input) = &self.input_ring {
            let sequence = self.processed_frames.load(Ordering::Relaxed);
            input[sequence as usize & (input.len() - 1)]
                .store(pack(left, right), Ordering::Relaxed);
        }
    }

    /// Records the processed frame and publishes it. RT-safe.
    pub(crate) fn capture_output(&self, left: f32, right: f32) {
        atomic_max_f32(&self.output_peak_bits, finite_peak(left, right));
        let sequence = self.processed_frames.load(Ordering::Relaxed);
        if let Some(output) = &self.output_ring {
            output[sequence as usize & (output.len() - 1)]
                .store(pack(left, right), Ordering::Relaxed);
        }
        self.processed_frames
            .store(sequence.wrapping_add(1), Ordering::Release);
    }

    /// Folds a linear gain drained from the processor into every reader's hold.
    pub(crate) fn fold_gain_reduction(&self, gain: f32) {
        let gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            1.0
        };
        for hold in &self.gain_reduction_holds {
            let mut current = hold.load(Ordering::Relaxed);
            while gain < f32::from_bits(current) {
                match hold.compare_exchange_weak(
                    current,
                    gain.to_bits(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(actual) => current = actual,
                }
            }
        }
    }

    /// Takes one reader's strongest linear gain since that reader's previous take.
    pub(crate) fn take_gain_reduction(&self, reader: GainReductionReader) -> f32 {
        f32::from_bits(
            self.gain_reduction_holds[reader as usize].swap(1.0_f32.to_bits(), Ordering::AcqRel),
        )
    }

    /// Builds an editor snapshot, draining the editor's peak holds.
    pub(crate) fn snapshot(
        &self,
        instance_id: InstanceId,
        gain_reduction_db: Option<f32>,
    ) -> InstanceMeterSnapshot {
        let (input_spectrum, output_spectrum) = if let Some(output) = &self.output_ring {
            let (input, output) = (0..3)
                .find_map(|_| {
                    let end = self.processed_frames.load(Ordering::Acquire);
                    let input = self
                        .input_ring
                        .as_ref()
                        .map(|ring| read_ring_until(ring, end));
                    let output = read_ring_until(output, end);
                    (self.processed_frames.load(Ordering::Acquire) == end)
                        .then_some((input, output))
                })
                .unwrap_or_else(|| (self.input_ring.as_ref().map(|_| Vec::new()), Vec::new()));
            let mut analyzer = self
                .analyzer
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let analyzer = analyzer.get_or_insert_with(SpectrumFft::new);
            (
                input.map(|samples| analyzer.analyze(&samples, self.sample_rate)),
                (self.input_ring.is_some() || !output.is_empty())
                    .then(|| analyzer.analyze(&output, self.sample_rate)),
            )
        } else {
            (None, None)
        };
        InstanceMeterSnapshot {
            instance_id,
            processed_frames: self.processed_frames.load(Ordering::Acquire),
            input_peak_db: amplitude_to_db(f64::from(f32::from_bits(
                self.input_peak_bits.swap(0, Ordering::AcqRel),
            ))) as f32,
            output_peak_db: amplitude_to_db(f64::from(f32::from_bits(
                self.output_peak_bits.swap(0, Ordering::AcqRel),
            ))) as f32,
            gain_reduction_db,
            input_spectrum,
            output_spectrum,
            drum_peaks: None,
        }
    }
}

type StereoFrame = (f32, f32);

/// Converts a linear gain drained from a processor into positive reduction decibels.
pub(crate) fn gain_to_reduction_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        120.0
    } else {
        (-20.0 * gain.log10()).clamp(0.0, 120.0)
    }
}

fn finite_peak(left: f32, right: f32) -> f32 {
    let peak = left.abs().max(right.abs());
    if peak.is_finite() { peak } else { 0.0 }
}

fn pack(left: f32, right: f32) -> u64 {
    u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32)
}

fn read_ring_until(ring: &[AtomicU64], end: u64) -> Vec<(f32, f32)> {
    let count = usize::try_from(end.min(ring.len() as u64)).unwrap_or(0);
    let start = end.saturating_sub(count as u64);
    (start..end)
        .map(|sequence| {
            let packed = ring[sequence as usize % ring.len()].load(Ordering::Acquire);
            (
                f32::from_bits(packed as u32),
                f32::from_bits((packed >> 32) as u32),
            )
        })
        .collect()
}

fn read_sample_ring(ring: &[AtomicU64], write_sequence: &AtomicU64) -> Vec<(f32, f32)> {
    for _ in 0..3 {
        let end = write_sequence.load(Ordering::Acquire);
        let samples = read_ring_until(ring, end);
        if write_sequence.load(Ordering::Acquire) == end {
            return samples;
        }
    }
    Vec::new()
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

    const REFERENCE_RADIUS: usize = 16;
    const REFERENCE_TAPS: usize = 2 * REFERENCE_RADIUS;

    // Phase-major reference from a10ed62c, independent of the production
    // ring, coefficient table and peak accumulator.
    struct ReferenceTruePeak([[f64; REFERENCE_TAPS]; 3]);

    impl ReferenceTruePeak {
        fn new() -> Self {
            Self(std::array::from_fn(|phase| {
                std::array::from_fn(|tap| {
                    use std::f64::consts::PI;

                    let index = tap as isize + 1 - REFERENCE_RADIUS as isize;
                    let distance = (phase + 1) as f64 * 0.25 - index as f64;
                    let angle = PI * distance;
                    (angle.sin() / angle)
                        * (0.5 + 0.5 * (PI * distance / REFERENCE_RADIUS as f64).cos())
                })
            }))
        }

        fn frame_peak(&self, history: &[[f32; 2]]) -> f32 {
            let [left, right] = history[history.len() - 1];
            let mut peak = left.abs().max(right.abs());
            if history.len() >= REFERENCE_TAPS {
                let tail = &history[history.len() - REFERENCE_TAPS..];
                for phase in &self.0 {
                    for channel in 0..2 {
                        let mut sum = 0.0;
                        let mut norm = 0.0;
                        for (frame, &w) in tail.iter().zip(phase) {
                            sum += f64::from(frame[channel]) * w;
                            norm += w;
                        }
                        peak = peak.max((sum / norm).abs() as f32);
                    }
                }
            }
            peak
        }
    }

    fn true_peak_fixture() -> Vec<[f32; 2]> {
        (0..3 * MASTER_SPECTRUM_FFT_SIZE)
            .map(|n| {
                // Alternate which channel has intersample overshoot; these
                // bursts straddle startup and physical ring boundaries.
                let burst = if n % 4 < 2 { 0.75 } else { -0.75 };
                let distance = n % MASTER_SPECTRUM_FFT_SIZE;
                let mut frame = [
                    ((n * 37) % 101) as f32 / 256.0 - 0.2,
                    ((n * 83) % 127) as f32 / 256.0 - 0.25,
                ];
                if !(64..MASTER_SPECTRUM_FFT_SIZE - 64).contains(&distance) {
                    frame[n / MASTER_SPECTRUM_FFT_SIZE % 2] = burst;
                }
                frame
            })
            .collect()
    }

    #[test]
    fn true_peak_reference_bits_match_at_startup_and_through_ring_wrap() {
        let meter = MasterMeter::new(48_000);
        let reference = ReferenceTruePeak::new();
        let frames = true_peak_fixture();
        let mut overshoot = [false; 2];
        for (index, frame) in frames.iter().enumerate() {
            meter.capture(frame);
            let expected = reference.frame_peak(&frames[..=index]);
            assert_eq!(
                meter.true_peak_hold_bits.swap(0, Ordering::AcqRel),
                expected.to_bits(),
                "frame {index}"
            );
            let ring_offset = index % MASTER_SPECTRUM_FFT_SIZE;
            // The whole reference window is in the burst of just one channel.
            if (REFERENCE_TAPS..64).contains(&ring_offset) {
                overshoot[index / MASTER_SPECTRUM_FFT_SIZE % 2] |= expected > 0.75;
            }
        }
        assert_eq!(
            overshoot,
            [true, true],
            "exercise interpolation in both channels"
        );
    }

    #[test]
    fn true_peak_ring_loads_each_tap_only_once() {
        let meter = MasterMeter::new(48_000);
        let frames = true_peak_fixture();
        for frame in &frames[..REFERENCE_TAPS - 1] {
            meter.capture(frame);
        }
        assert_eq!(meter.true_peak_ring_loads.load(Ordering::Relaxed), 0);

        for frame in &frames[REFERENCE_TAPS - 1..] {
            meter.capture(frame);
        }
        let windows = frames.len() - REFERENCE_TAPS + 1;
        assert_eq!(
            meter.true_peak_ring_loads.load(Ordering::Relaxed),
            (windows * REFERENCE_TAPS) as u64,
            "load each packed stereo tap once, not once per phase"
        );
    }

    #[test]
    fn true_peak_capture_preserves_peak_and_ring_with_concurrent_readers() {
        use std::sync::Barrier;

        // An odd block size puts the physical wraps inside concurrent rounds.
        const BLOCK: usize = 127;
        let frames = true_peak_fixture();
        let rounds = frames.len().div_ceil(BLOCK);
        let meter = MasterMeter::new(48_000);
        let barrier = Barrier::new(3);
        let (observed, trailing) = std::thread::scope(|scope| {
            let levels = scope.spawn(|| {
                let mut peaks = Vec::with_capacity(rounds);
                for _ in 0..rounds {
                    barrier.wait();
                    peaks.push(meter.snapshot().true_peak_db);
                    barrier.wait();
                }
                peaks
            });
            let spectra = scope.spawn(|| {
                let mut valid = true;
                for _ in 0..rounds {
                    barrier.wait();
                    let spectrum = meter.spectrum();
                    valid &= spectrum.fft_size == MASTER_SPECTRUM_FFT_SIZE
                        && spectrum.magnitudes_db.len() == MASTER_SPECTRUM_FFT_SIZE / 2 + 1
                        && spectrum.magnitudes_db.iter().all(|v| v.is_finite());
                    barrier.wait();
                }
                valid
            });
            let mut trailing = Vec::with_capacity(rounds);
            for block in frames.chunks(BLOCK) {
                barrier.wait();
                for frame in block {
                    meter.capture(frame);
                }
                barrier.wait();
                // Both readers are done with this block and cannot start the
                // next one until the writer reaches the next barrier.
                trailing.push(meter.snapshot().true_peak_db);
            }
            assert!(spectra.join().unwrap(), "spectrum remains readable");
            (levels.join().unwrap(), trailing)
        });

        // The two drains partition each block at a scheduling-dependent point.
        // Neither the split nor the FFT's choice of window changes its maximum.
        let reference = ReferenceTruePeak::new();
        for (round, (during, after)) in observed.into_iter().zip(trailing).enumerate() {
            let start = round * BLOCK;
            let end = (start + BLOCK).min(frames.len());
            let expected = (start..end)
                .map(|i| reference.frame_peak(&frames[..=i]))
                .fold(0.0_f32, f32::max);
            assert_eq!(
                during.max(after).to_bits(),
                (amplitude_to_db(f64::from(expected)) as f32).to_bits(),
                "round {round}"
            );
        }
        assert_eq!(meter.snapshot().true_peak_db, LUFS_FLOOR as f32);

        let samples = meter.latest_samples();
        let tail = &frames[frames.len() - MASTER_SPECTRUM_FFT_SIZE..];
        assert_eq!(samples.len(), tail.len());
        for ((left, right), frame) in samples.into_iter().zip(tail) {
            assert_eq!([left, right].map(f32::to_bits), frame.map(f32::to_bits));
        }
    }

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

    fn sine_frames(frequency: f32, amplitude: f32, frames: usize) -> Vec<(f32, f32)> {
        (0..frames)
            .map(|frame| {
                let value = amplitude
                    * (2.0 * std::f32::consts::PI * frequency * frame as f32 / 48_000.0).sin();
                (value, value)
            })
            .collect()
    }

    #[test]
    fn instance_tap_reports_input_and_output_spectra_independently() {
        let tap = InstanceMeterTap::new(48_000, true, true);
        for (left, right) in sine_frames(1_000.0, 0.5, MASTER_SPECTRUM_FFT_SIZE) {
            tap.capture_input(left, right);
            tap.capture_output(left * 0.25, right * 0.25);
        }
        let snapshot = tap.snapshot(InstanceId::from_uuid(uuid::Uuid::from_u128(1)), None);
        let peak_bin = |spectrum: &MasterSpectrumSnapshot| {
            let (bin, db) = spectrum
                .magnitudes_db
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .expect("spectrum has bins");
            (bin as f32 * spectrum.bin_hz, *db)
        };
        let (input_hz, input_db) = peak_bin(snapshot.input_spectrum.as_ref().expect("spectral"));
        let (output_hz, output_db) = peak_bin(snapshot.output_spectrum.as_ref().expect("spectral"));
        assert!((input_hz - 1_000.0).abs() < 50.0, "{input_hz}");
        assert!((output_hz - 1_000.0).abs() < 50.0, "{output_hz}");
        // 0.25 linear is about -12 dB.
        assert!(
            (input_db - output_db - 12.0).abs() < 1.0,
            "{input_db} {output_db}"
        );
        assert!((snapshot.input_peak_db - -6.0).abs() < 0.2);
        assert!((snapshot.output_peak_db - -18.0).abs() < 0.2);
        assert_eq!(snapshot.processed_frames, MASTER_SPECTRUM_FFT_SIZE as u64);
    }

    #[test]
    fn output_only_tap_uses_instrument_samples_without_an_input_fft() {
        let tap = InstanceMeterTap::new(48_000, false, true);
        for (left, right) in sine_frames(440.0, 0.5, MASTER_SPECTRUM_FFT_SIZE) {
            tap.capture_input(0.0, 0.0);
            tap.capture_output(left, right);
        }
        let snapshot = tap.snapshot(InstanceId::from_uuid(uuid::Uuid::from_u128(1)), None);
        assert!(snapshot.input_spectrum.is_none());
        let output = snapshot.output_spectrum.unwrap();
        let (bin, db) = output
            .magnitudes_db
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert!((bin as f32 * output.bin_hz - 440.0).abs() < output.bin_hz);
        assert!((-7.0..-5.0).contains(db));
    }

    #[test]
    fn instance_tap_peaks_drain_and_non_spectral_taps_skip_fft() {
        let tap = InstanceMeterTap::new(48_000, false, false);
        tap.capture_input(0.5, -1.0);
        tap.capture_output(f32::NAN, 0.25);
        let first = tap.snapshot(InstanceId::from_uuid(uuid::Uuid::from_u128(1)), Some(3.0));
        assert!(first.input_peak_db.abs() < 0.01);
        assert!((first.output_peak_db - -12.04).abs() < 0.05);
        assert!(first.input_spectrum.is_none() && first.output_spectrum.is_none());
        assert_eq!(first.gain_reduction_db, Some(3.0));
        let second = tap.snapshot(InstanceId::from_uuid(uuid::Uuid::from_u128(1)), None);
        assert_eq!(second.input_peak_db, LUFS_FLOOR as f32);
        assert_eq!(second.processed_frames, 1);
    }

    #[test]
    fn gain_reduction_readers_do_not_steal_each_others_peaks() {
        let tap = InstanceMeterTap::new(48_000, false, false);
        tap.fold_gain_reduction(0.5);
        assert_eq!(tap.take_gain_reduction(GainReductionReader::Mixer), 0.5);
        assert_eq!(tap.take_gain_reduction(GainReductionReader::Mixer), 1.0);
        tap.fold_gain_reduction(0.8);
        assert_eq!(tap.take_gain_reduction(GainReductionReader::Editor), 0.5);
        assert_eq!(tap.take_gain_reduction(GainReductionReader::Mixer), 0.8);
        tap.fold_gain_reduction(f32::NAN);
        assert_eq!(tap.take_gain_reduction(GainReductionReader::Editor), 1.0);
        assert!((gain_to_reduction_db(0.5) - 6.02).abs() < 0.01);
        assert_eq!(gain_to_reduction_db(0.0), 120.0);
    }
}
