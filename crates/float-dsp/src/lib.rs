//! Offline DSP analysis shared by previews and future ML-worker augmentation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Human- and machine-readable metadata for one DSP parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParameterMetadata {
    /// Stable parameter identifier.
    pub id: &'static str,
    /// User-visible name.
    pub name: &'static str,
    /// Display unit.
    pub unit: &'static str,
    /// Minimum accepted value.
    pub min: f64,
    /// Maximum accepted value.
    pub max: f64,
    /// Default value.
    pub default: f64,
    /// Plain-language explanation suitable for AI explanations.
    pub description: &'static str,
}

/// Backend-independent stereo DSP processor.
pub trait StereoProcessor {
    /// Returns the processor's stable parameter catalog.
    fn parameters(&self) -> &'static [ParameterMetadata];
    /// Sets one parameter in its display-unit domain.
    fn set_parameter(&mut self, id: &str, value: f64) -> bool;
    /// Reads one parameter in its display-unit domain.
    fn parameter(&self, id: &str) -> Option<f64>;
    /// Processes interleaved stereo audio in place.
    fn process_stereo(&mut self, samples: &mut [f32]);
    /// Resets all signal-history state without changing parameters.
    fn reset(&mut self);
}

/// Stable built-in equalizer parameter metadata.
pub const EQ_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "low_gain_db",
        name: "Low Gain",
        unit: "dB",
        min: -18.0,
        max: 18.0,
        default: 0.0,
        description: "Boosts or cuts low frequencies below the low shelf frequency.",
    },
    ParameterMetadata {
        id: "mid_gain_db",
        name: "Mid Gain",
        unit: "dB",
        min: -18.0,
        max: 18.0,
        default: 0.0,
        description: "Boosts or cuts frequencies around the selected mid frequency.",
    },
    ParameterMetadata {
        id: "mid_frequency_hz",
        name: "Mid Frequency",
        unit: "Hz",
        min: 120.0,
        max: 8_000.0,
        default: 1_000.0,
        description: "Chooses the center frequency affected by the mid gain control.",
    },
    ParameterMetadata {
        id: "high_gain_db",
        name: "High Gain",
        unit: "dB",
        min: -18.0,
        max: 18.0,
        default: 0.0,
        description: "Boosts or cuts high frequencies above the high shelf frequency.",
    },
];

/// Stable built-in compressor parameter metadata.
pub const COMPRESSOR_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "threshold_db",
        name: "Threshold",
        unit: "dB",
        min: -60.0,
        max: 0.0,
        default: -18.0,
        description: "Sets the level above which gain reduction begins.",
    },
    ParameterMetadata {
        id: "ratio",
        name: "Ratio",
        unit: ":1",
        min: 1.0,
        max: 20.0,
        default: 4.0,
        description: "Controls how strongly signals above the threshold are reduced.",
    },
    ParameterMetadata {
        id: "attack_ms",
        name: "Attack",
        unit: "ms",
        min: 0.1,
        max: 200.0,
        default: 10.0,
        description: "Controls how quickly compression reacts to a louder signal.",
    },
    ParameterMetadata {
        id: "release_ms",
        name: "Release",
        unit: "ms",
        min: 5.0,
        max: 2_000.0,
        default: 100.0,
        description: "Controls how quickly gain returns after the signal becomes quieter.",
    },
    ParameterMetadata {
        id: "makeup_gain_db",
        name: "Makeup Gain",
        unit: "dB",
        min: -12.0,
        max: 24.0,
        default: 0.0,
        description: "Raises or lowers the output after gain reduction.",
    },
];

/// Three-band stereo equalizer shared by BuiltIn and CLAP wrappers.
pub struct ThreeBandEq {
    sample_rate: f64,
    low_gain_db: f64,
    mid_gain_db: f64,
    mid_frequency_hz: f64,
    high_gain_db: f64,
    low: [OnePole; 2],
    high: [OnePole; 2],
}

impl ThreeBandEq {
    /// Creates a flat equalizer at the requested sample rate.
    pub fn new(sample_rate: u32) -> Self {
        let mut value = Self {
            sample_rate: f64::from(sample_rate.max(1)),
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            mid_frequency_hz: 1_000.0,
            high_gain_db: 0.0,
            low: [OnePole::default(), OnePole::default()],
            high: [OnePole::default(), OnePole::default()],
        };
        value.update_coefficients();
        value
    }

    fn update_coefficients(&mut self) {
        for filter in &mut self.low {
            filter.set_cutoff(self.sample_rate, 180.0);
        }
        for filter in &mut self.high {
            filter.set_cutoff(self.sample_rate, self.mid_frequency_hz);
        }
    }
}

impl StereoProcessor for ThreeBandEq {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        EQ_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match id {
            "low_gain_db" if (-18.0..=18.0).contains(&value) => self.low_gain_db = value,
            "mid_gain_db" if (-18.0..=18.0).contains(&value) => self.mid_gain_db = value,
            "mid_frequency_hz" if (120.0..=8_000.0).contains(&value) => {
                self.mid_frequency_hz = value;
                self.update_coefficients();
            }
            "high_gain_db" if (-18.0..=18.0).contains(&value) => self.high_gain_db = value,
            _ => return false,
        }
        true
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "low_gain_db" => Some(self.low_gain_db),
            "mid_gain_db" => Some(self.mid_gain_db),
            "mid_frequency_hz" => Some(self.mid_frequency_hz),
            "high_gain_db" => Some(self.high_gain_db),
            _ => None,
        }
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        let low_gain = db_to_linear(self.low_gain_db);
        let mid_gain = db_to_linear(self.mid_gain_db);
        let high_gain = db_to_linear(self.high_gain_db);
        for frame in samples.chunks_exact_mut(2) {
            for (channel, sample) in frame.iter_mut().enumerate() {
                let input = *sample;
                let low = self.low[channel].process(input);
                let below_high = self.high[channel].process(input);
                let mid = below_high - low;
                let high = input - below_high;
                *sample = low * low_gain + mid * mid_gain + high * high_gain;
            }
        }
    }

    fn reset(&mut self) {
        self.low = [OnePole::default(), OnePole::default()];
        self.high = [OnePole::default(), OnePole::default()];
        self.update_coefficients();
    }
}

/// Feed-forward stereo compressor shared by BuiltIn and CLAP wrappers.
pub struct Compressor {
    sample_rate: f64,
    threshold_db: f64,
    ratio: f64,
    attack_ms: f64,
    release_ms: f64,
    makeup_gain_db: f64,
    envelope: f64,
}

impl Compressor {
    /// Creates a compressor with the documented defaults.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            makeup_gain_db: 0.0,
            envelope: 0.0,
        }
    }
}

impl StereoProcessor for Compressor {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        COMPRESSOR_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match id {
            "threshold_db" if (-60.0..=0.0).contains(&value) => self.threshold_db = value,
            "ratio" if (1.0..=20.0).contains(&value) => self.ratio = value,
            "attack_ms" if (0.1..=200.0).contains(&value) => self.attack_ms = value,
            "release_ms" if (5.0..=2_000.0).contains(&value) => self.release_ms = value,
            "makeup_gain_db" if (-12.0..=24.0).contains(&value) => self.makeup_gain_db = value,
            _ => return false,
        }
        true
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "threshold_db" => Some(self.threshold_db),
            "ratio" => Some(self.ratio),
            "attack_ms" => Some(self.attack_ms),
            "release_ms" => Some(self.release_ms),
            "makeup_gain_db" => Some(self.makeup_gain_db),
            _ => None,
        }
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        let attack = time_coefficient(self.sample_rate, self.attack_ms);
        let release = time_coefficient(self.sample_rate, self.release_ms);
        let makeup = db_to_linear(self.makeup_gain_db);
        for frame in samples.chunks_exact_mut(2) {
            let detector = f64::from(frame[0].abs().max(frame[1].abs()));
            let coefficient = if detector > self.envelope {
                attack
            } else {
                release
            };
            self.envelope = coefficient * self.envelope + (1.0 - coefficient) * detector;
            let level_db = 20.0 * self.envelope.max(1.0e-12).log10();
            let reduction_db = if level_db > self.threshold_db {
                (self.threshold_db + (level_db - self.threshold_db) / self.ratio) - level_db
            } else {
                0.0
            };
            let gain = db_to_linear(reduction_db) * makeup;
            frame[0] *= gain;
            frame[1] *= gain;
        }
    }

    fn reset(&mut self) {
        self.envelope = 0.0;
    }
}

#[derive(Clone, Copy, Default)]
struct OnePole {
    coefficient: f32,
    state: f32,
}

impl OnePole {
    fn set_cutoff(&mut self, sample_rate: f64, frequency: f64) {
        self.coefficient = (-2.0 * std::f64::consts::PI * frequency / sample_rate).exp() as f32;
    }

    fn process(&mut self, input: f32) -> f32 {
        self.state = (1.0 - self.coefficient) * input + self.coefficient * self.state;
        self.state
    }
}

fn db_to_linear(db: f64) -> f32 {
    10.0_f64.powf(db / 20.0) as f32
}

fn time_coefficient(sample_rate: f64, milliseconds: f64) -> f64 {
    (-1.0 / (sample_rate * milliseconds * 0.001)).exp()
}

/// Extensible analysis selector. ML-backed variants can be added without changing
/// the result envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AnalysisKind {
    /// Run every Phase 2 DSP analysis.
    Full,
    /// BS.1770 loudness and true peak only.
    Loudness,
    /// Fixed-band spectrum, centroid, and crest factor only.
    Spectrum,
    /// Silence and clipping diagnostics only.
    Diagnostics,
    /// ML-worker-backed embedding. This is not computed by DSP analysis.
    Embedding,
}

/// One half-open sample-frame interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FrameRange {
    /// First frame.
    pub start_frame: u64,
    /// Frame after the interval.
    pub end_frame: u64,
}

/// BS.1770 loudness and peak summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LoudnessSummary {
    /// Gated integrated loudness in LUFS, or `None` for digital silence.
    pub integrated_lufs: Option<f64>,
    /// Maximum three-second sliding loudness in LUFS.
    pub max_short_term_lufs: Option<f64>,
    /// Four-times oversampled true peak in dBTP.
    pub true_peak_dbtp: f64,
}

/// Five fixed-band RMS energy values in dBFS.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BandEnergySummary {
    /// 20-120 Hz.
    pub low_db: f64,
    /// 120-500 Hz.
    pub low_mid_db: f64,
    /// 500-2,000 Hz.
    pub mid_db: f64,
    /// 2,000-6,000 Hz.
    pub high_mid_db: f64,
    /// 6,000 Hz to Nyquist.
    pub high_db: f64,
}

/// Spectrum and dynamics summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SpectrumSummary {
    /// Fixed-band RMS energy.
    pub bands: BandEnergySummary,
    /// Magnitude-weighted spectral centroid.
    pub centroid_hz: f64,
    /// Peak-to-RMS ratio in decibels.
    pub crest_factor_db: f64,
}

/// Silence and clipping diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DiagnosticSummary {
    /// Intervals below -60 dBFS for at least 100 ms.
    pub silence: Vec<FrameRange>,
    /// Intervals containing at least three consecutive full-scale samples.
    pub clipping: Vec<FrameRange>,
}

/// ML embedding result carried alongside, not inside, interpretable DSP metrics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EmbeddingSummary {
    /// Embedding values returned by the non-RT ML worker.
    pub vector: Vec<f32>,
    /// Model identifier used for the embedding.
    pub model_id: String,
    /// Model version used for the embedding.
    pub model_version: String,
    /// Worker execution provider identifier.
    pub ep_id: String,
    /// Content-addressed worker cache key.
    pub cache_key: String,
    /// Whether the supervisor served the result from cache.
    pub cache_hit: bool,
}

/// Complete structured Phase 2 DSP result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnalysisSummary {
    /// Analysis selector used.
    pub kind: AnalysisKind,
    /// Timeline sample rate.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u16,
    /// Number of analyzed frames.
    pub frames: u64,
    /// Loudness fields, when requested.
    pub loudness: Option<LoudnessSummary>,
    /// Spectrum fields, when requested.
    pub spectrum: Option<SpectrumSummary>,
    /// Diagnostic fields, when requested.
    pub diagnostics: Option<DiagnosticSummary>,
    /// ML-worker embedding fields, only when explicitly requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<EmbeddingSummary>,
}

/// Analyzes interleaved PCM. Empty input is accepted as digital silence.
pub fn analyze_interleaved(
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    kind: AnalysisKind,
) -> AnalysisSummary {
    let channel_count = usize::from(channels.max(1));
    let frames = samples.len() / channel_count;
    let mono = downmix(samples, channel_count);
    let wants_loudness = matches!(kind, AnalysisKind::Full | AnalysisKind::Loudness);
    let wants_spectrum = matches!(kind, AnalysisKind::Full | AnalysisKind::Spectrum);
    let wants_diagnostics = matches!(kind, AnalysisKind::Full | AnalysisKind::Diagnostics);
    AnalysisSummary {
        kind,
        sample_rate,
        channels,
        frames: frames as u64,
        loudness: wants_loudness.then(|| loudness(&mono, sample_rate)),
        spectrum: wants_spectrum.then(|| spectrum(&mono, sample_rate)),
        diagnostics: wants_diagnostics.then(|| diagnostics(&mono, sample_rate)),
        embedding: None,
    }
}

fn downmix(samples: &[f32], channels: usize) -> Vec<f64> {
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().map(|sample| f64::from(*sample)).sum::<f64>() / channels as f64)
        .collect()
}

fn loudness(mono: &[f64], sample_rate: u32) -> LoudnessSummary {
    let weighted = k_weight(mono, sample_rate);
    let block = ((sample_rate as f64 * 0.4).round() as usize).max(1);
    let step = ((sample_rate as f64 * 0.1).round() as usize).max(1);
    let energies = window_energies(&weighted, block, step);
    let absolute: Vec<f64> = energies
        .iter()
        .copied()
        .filter(|energy| energy_to_lufs(*energy) >= -70.0)
        .collect();
    let preliminary = mean(&absolute);
    let relative_gate = energy_to_lufs(preliminary) - 10.0;
    let gated: Vec<f64> = absolute
        .into_iter()
        .filter(|energy| energy_to_lufs(*energy) >= relative_gate)
        .collect();
    let integrated = mean(&gated);
    let short = ((sample_rate as f64 * 3.0).round() as usize).max(1);
    let max_short = window_energies(&weighted, short, step)
        .into_iter()
        .map(energy_to_lufs)
        .filter(|value| value.is_finite())
        .reduce(f64::max);
    let true_peak = true_peak_linear(mono);
    LoudnessSummary {
        integrated_lufs: (integrated > 0.0).then(|| energy_to_lufs(integrated)),
        max_short_term_lufs: max_short,
        true_peak_dbtp: linear_to_db(true_peak),
    }
}

// Coefficients follow the BS.1770 K-weighting transfer functions and are
// recalculated for the project rate using the bilinear-transform formulas.
fn k_weight(input: &[f64], sample_rate: u32) -> Vec<f64> {
    let shelf = high_shelf_coefficients(
        sample_rate as f64,
        1_681.974_450_955_533,
        3.999_843_853_973_347,
        0.707_175_236_955_419_6,
    );
    let high_pass = high_pass_coefficients(
        sample_rate as f64,
        38.135_470_876_024_44,
        0.500_327_037_323_877_3,
    );
    let mut first = Biquad::new(shelf);
    let mut second = Biquad::new(high_pass);
    input
        .iter()
        .map(|sample| second.process(first.process(*sample)))
        .collect()
}

#[derive(Clone, Copy)]
struct Coefficients {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

struct Biquad {
    coefficients: Coefficients,
    z1: f64,
    z2: f64,
}

impl Biquad {
    const fn new(coefficients: Coefficients) -> Self {
        Self {
            coefficients,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, input: f64) -> f64 {
        let output = self.coefficients.b0 * input + self.z1;
        self.z1 = self.coefficients.b1 * input - self.coefficients.a1 * output + self.z2;
        self.z2 = self.coefficients.b2 * input - self.coefficients.a2 * output;
        output
    }
}

fn high_shelf_coefficients(sample_rate: f64, frequency: f64, gain_db: f64, q: f64) -> Coefficients {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let omega = 2.0 * std::f64::consts::PI * frequency / sample_rate;
    let alpha = omega.sin() / (2.0 * q);
    let beta = 2.0 * a.sqrt() * alpha;
    let cos = omega.cos();
    normalize(
        a * ((a + 1.0) + (a - 1.0) * cos + beta),
        -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
        a * ((a + 1.0) + (a - 1.0) * cos - beta),
        (a + 1.0) - (a - 1.0) * cos + beta,
        2.0 * ((a - 1.0) - (a + 1.0) * cos),
        (a + 1.0) - (a - 1.0) * cos - beta,
    )
}

fn high_pass_coefficients(sample_rate: f64, frequency: f64, q: f64) -> Coefficients {
    let omega = 2.0 * std::f64::consts::PI * frequency / sample_rate;
    let alpha = omega.sin() / (2.0 * q);
    let cos = omega.cos();
    normalize(
        (1.0 + cos) / 2.0,
        -(1.0 + cos),
        (1.0 + cos) / 2.0,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

fn normalize(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Coefficients {
    Coefficients {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn window_energies(samples: &[f64], window: usize, step: usize) -> Vec<f64> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        let end = (start + window).min(samples.len());
        if end - start < window / 2 {
            break;
        }
        result.push(
            samples[start..end]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f64>()
                / (end - start) as f64,
        );
        start = start.saturating_add(step);
    }
    result
}

fn energy_to_lufs(energy: f64) -> f64 {
    if energy <= 0.0 {
        f64::NEG_INFINITY
    } else {
        -0.691 + 10.0 * energy.log10()
    }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn true_peak_linear(samples: &[f64]) -> f64 {
    samples.windows(2).fold(
        samples.first().copied().unwrap_or(0.0).abs(),
        |peak, pair| {
            (1..=4).fold(peak, |candidate, phase| {
                let t = phase as f64 / 4.0;
                candidate.max((pair[0] + (pair[1] - pair[0]) * t).abs())
            })
        },
    )
}

fn spectrum(samples: &[f64], sample_rate: u32) -> SpectrumSummary {
    let size = samples.len().min(4096);
    if size == 0 {
        return SpectrumSummary {
            bands: BandEnergySummary {
                low_db: -120.0,
                low_mid_db: -120.0,
                mid_db: -120.0,
                high_mid_db: -120.0,
                high_db: -120.0,
            },
            centroid_hz: 0.0,
            crest_factor_db: 0.0,
        };
    }
    let start = samples.len().saturating_sub(size);
    let windowed: Vec<f64> = samples[start..]
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let window =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * index as f64 / size as f64).cos();
            sample * window
        })
        .collect();
    let bins = (size / 2).min(1024);
    let mut band_power = [0.0; 5];
    let mut weighted_frequency = 0.0;
    let mut magnitude_sum = 0.0;
    for bin in 1..bins {
        let angle = 2.0 * std::f64::consts::PI * bin as f64 / size as f64;
        let (real, imag) =
            windowed
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(real, imag), (index, sample)| {
                    let phase = angle * index as f64;
                    (real + sample * phase.cos(), imag - sample * phase.sin())
                });
        let magnitude = real.hypot(imag);
        let frequency = bin as f64 * sample_rate as f64 / size as f64;
        let band = if frequency < 120.0 {
            0
        } else if frequency < 500.0 {
            1
        } else if frequency < 2_000.0 {
            2
        } else if frequency < 6_000.0 {
            3
        } else {
            4
        };
        band_power[band] += magnitude * magnitude;
        weighted_frequency += frequency * magnitude;
        magnitude_sum += magnitude;
    }
    let rms =
        (samples.iter().map(|sample| sample * sample).sum::<f64>() / samples.len() as f64).sqrt();
    let peak = samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0, f64::max);
    SpectrumSummary {
        bands: BandEnergySummary {
            low_db: power_to_db(band_power[0]),
            low_mid_db: power_to_db(band_power[1]),
            mid_db: power_to_db(band_power[2]),
            high_mid_db: power_to_db(band_power[3]),
            high_db: power_to_db(band_power[4]),
        },
        centroid_hz: if magnitude_sum > 0.0 {
            weighted_frequency / magnitude_sum
        } else {
            0.0
        },
        crest_factor_db: if rms > 0.0 {
            20.0 * (peak / rms).log10()
        } else {
            0.0
        },
    }
}

fn diagnostics(samples: &[f64], sample_rate: u32) -> DiagnosticSummary {
    let silence_threshold = 10.0_f64.powf(-60.0 / 20.0);
    let minimum_silence = (sample_rate / 10) as usize;
    DiagnosticSummary {
        silence: runs(
            samples,
            |sample| sample.abs() <= silence_threshold,
            minimum_silence,
        ),
        clipping: runs(samples, |sample| sample.abs() >= 0.999_969, 3),
    }
}

fn runs(samples: &[f64], predicate: impl Fn(f64) -> bool, minimum: usize) -> Vec<FrameRange> {
    let mut result = Vec::new();
    let mut start = None;
    for (index, sample) in samples
        .iter()
        .copied()
        .chain(std::iter::once(f64::NAN))
        .enumerate()
    {
        if predicate(sample) {
            start.get_or_insert(index);
        } else if let Some(run_start) = start.take()
            && index.saturating_sub(run_start) >= minimum
        {
            result.push(FrameRange {
                start_frame: run_start as u64,
                end_frame: index as u64,
            });
        }
    }
    result
}

fn power_to_db(power: f64) -> f64 {
    if power <= 0.0 {
        -120.0
    } else {
        (10.0 * power.log10()).max(-120.0)
    }
}

fn linear_to_db(value: f64) -> f64 {
    if value <= 0.0 {
        -120.0
    } else {
        20.0 * value.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bs1770_reference_one_khz_sine_matches_expected_lufs() {
        let sample_rate = 48_000;
        let amplitude = 10.0_f64.powf(-23.0 / 20.0);
        let samples: Vec<f32> = (0..sample_rate * 10)
            .map(|index| {
                (amplitude
                    * (2.0 * std::f64::consts::PI * 1_000.0 * index as f64 / sample_rate as f64)
                        .sin()) as f32
            })
            .collect();
        let result = analyze_interleaved(&samples, 1, sample_rate, AnalysisKind::Loudness);
        let lufs = result.loudness.unwrap().integrated_lufs.unwrap();
        // A -23 dBFS-peak sine has -26.01 dBFS RMS; BS.1770 K-weighting and
        // the -0.691 calibration constant place this vector near -26.3 LUFS.
        assert!((-26.5..=-26.0).contains(&lufs), "{lufs}");
    }

    #[test]
    fn silence_and_consecutive_clipping_are_reported() {
        let mut samples = vec![0.0; 4_800];
        samples.extend([1.0, 1.0, 1.0]);
        let result = analyze_interleaved(&samples, 1, 48_000, AnalysisKind::Diagnostics);
        let diagnostics = result.diagnostics.unwrap();
        assert_eq!(
            diagnostics.silence[0],
            FrameRange {
                start_frame: 0,
                end_frame: 4_800
            }
        );
        assert_eq!(
            diagnostics.clipping[0],
            FrameRange {
                start_frame: 4_800,
                end_frame: 4_803
            }
        );
    }
}
