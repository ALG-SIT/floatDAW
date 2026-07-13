//! Offline DSP analysis shared by previews and future ML-worker augmentation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// WSOLA analysis settings used by graph construction and offline rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsolaQuality {
    /// Fixed, smaller grains suitable for low-latency graph preparation.
    Realtime,
    /// Longer grains and a wider similarity search for offline-quality output.
    High,
}

/// Pitch-preserving time-stretches interleaved audio with WSOLA.
///
/// `duration_factor` is the output/input frame ratio. All allocation and analysis happen in
/// this function; callers can put the returned immutable buffer directly in an RT graph.
pub fn wsola_stretch_interleaved(
    input: &[f32],
    channels: usize,
    duration_factor: f64,
    quality: WsolaQuality,
) -> Vec<f32> {
    if channels == 0 || input.is_empty() || !duration_factor.is_finite() || duration_factor <= 0.0 {
        return Vec::new();
    }
    let input_frames = input.len() / channels;
    if input_frames == 0 {
        return Vec::new();
    }
    let output_frames = ((input_frames as f64 * duration_factor).round() as usize).max(1);
    if input_frames < 32 || (duration_factor - 1.0).abs() < 1.0e-9 {
        let mut output = vec![0.0; output_frames * channels];
        let copied = output.len().min(input_frames * channels);
        output[..copied].copy_from_slice(&input[..copied]);
        return output;
    }

    let requested_window = match quality {
        WsolaQuality::Realtime => 512,
        WsolaQuality::High => 2_048,
    };
    let window = requested_window.min(input_frames).max(32);
    let synthesis_hop = (window / 2).max(1);
    let overlap = window - synthesis_hop;
    let search = match quality {
        WsolaQuality::Realtime => window / 8,
        WsolaQuality::High => window / 4,
    };
    let analysis_hop = synthesis_hop as f64 / duration_factor;
    let mut output = vec![0.0_f32; output_frames * channels];
    let mut weights = vec![0.0_f32; output_frames];

    add_wsola_grain(input, channels, 0, &mut output, &mut weights, 0, window);
    let mut output_position = synthesis_hop;
    let mut expected_input = analysis_hop;
    while output_position < output_frames {
        let maximum_start = input_frames.saturating_sub(window);
        let expected = (expected_input.round() as usize).min(maximum_start);
        let candidate = best_wsola_candidate(
            input,
            channels,
            &output,
            &weights,
            output_position,
            expected,
            maximum_start,
            overlap
                .min(output_position)
                .min(output_frames.saturating_sub(output_position)),
            search,
        );
        add_wsola_grain(
            input,
            channels,
            candidate,
            &mut output,
            &mut weights,
            output_position,
            window,
        );
        output_position = output_position.saturating_add(synthesis_hop);
        expected_input += analysis_hop;
    }

    for (frame, weight) in weights.into_iter().enumerate() {
        if weight > f32::EPSILON {
            for channel in 0..channels {
                output[frame * channels + channel] /= weight;
            }
        }
    }
    output
}

/// Pitch-shifts interleaved audio while preserving its frame count.
///
/// The source is first resampled with a 32-tap Hann-windowed sinc interpolator, then WSOLA
/// restores the original duration. Positive semitones raise pitch. All work and allocation
/// happen before the returned buffer is installed in an RT graph.
pub fn pitch_shift_interleaved(
    input: &[f32],
    channels: usize,
    semitones: f64,
    quality: WsolaQuality,
) -> Vec<f32> {
    if channels == 0 || input.is_empty() || !semitones.is_finite() {
        return Vec::new();
    }
    if semitones.abs() < 1.0e-9 {
        return input.to_vec();
    }
    let ratio = 2.0_f64.powf(semitones / 12.0);
    let input_frames = input.len() / channels;
    let pitched_frames = ((input_frames as f64 / ratio).round() as usize).max(1);
    let resampled = sinc_resample_interleaved(input, channels, pitched_frames);
    let restored = wsola_stretch_interleaved(&resampled, channels, ratio, quality);
    resize_interleaved(restored, channels, input_frames)
}

fn sinc_resample_interleaved(input: &[f32], channels: usize, output_frames: usize) -> Vec<f32> {
    const HALF_TAPS: i64 = 16;
    let input_frames = input.len() / channels;
    let scale = input_frames as f64 / output_frames as f64;
    let cutoff = (1.0 / scale).min(1.0);
    let mut output = vec![0.0; output_frames.saturating_mul(channels)];
    for output_frame in 0..output_frames {
        let position = (output_frame as f64 + 0.5) * scale - 0.5;
        let center = position.floor() as i64;
        let mut weight_sum = 0.0_f64;
        for tap in (center - HALF_TAPS + 1)..=(center + HALF_TAPS) {
            if !(0..input_frames as i64).contains(&tap) {
                continue;
            }
            let distance = position - tap as f64;
            let normalized = distance / HALF_TAPS as f64;
            let window = if normalized.abs() < 1.0 {
                0.5 + 0.5 * (std::f64::consts::PI * normalized).cos()
            } else {
                0.0
            };
            let x = std::f64::consts::PI * distance * cutoff;
            let sinc = if x.abs() < 1.0e-12 { 1.0 } else { x.sin() / x };
            let weight = cutoff * sinc * window;
            weight_sum += weight;
            for channel in 0..channels {
                output[output_frame * channels + channel] +=
                    (f64::from(input[tap as usize * channels + channel]) * weight) as f32;
            }
        }
        if weight_sum.abs() > 1.0e-12 {
            for channel in 0..channels {
                output[output_frame * channels + channel] /= weight_sum as f32;
            }
        }
    }
    output
}

fn resize_interleaved(mut samples: Vec<f32>, channels: usize, frames: usize) -> Vec<f32> {
    samples.resize(frames.saturating_mul(channels), 0.0);
    samples
}

#[allow(clippy::too_many_arguments)]
fn best_wsola_candidate(
    input: &[f32],
    channels: usize,
    output: &[f32],
    weights: &[f32],
    output_position: usize,
    expected: usize,
    maximum_start: usize,
    overlap: usize,
    search: usize,
) -> usize {
    if overlap == 0 {
        return expected;
    }
    let first = expected.saturating_sub(search);
    let last = expected.saturating_add(search).min(maximum_start);
    let coarse_step = if last.saturating_sub(first) > 128 {
        4
    } else {
        1
    };
    let mut best = expected;
    let mut best_score = f64::NEG_INFINITY;
    for candidate in (first..=last).step_by(coarse_step) {
        let score = wsola_similarity(
            input,
            channels,
            output,
            weights,
            output_position,
            candidate,
            overlap,
        );
        if score > best_score {
            best_score = score;
            best = candidate;
        }
    }
    let refine_first = best
        .saturating_sub(coarse_step.saturating_sub(1))
        .max(first);
    let refine_last = best.saturating_add(coarse_step.saturating_sub(1)).min(last);
    for candidate in refine_first..=refine_last {
        let score = wsola_similarity(
            input,
            channels,
            output,
            weights,
            output_position,
            candidate,
            overlap,
        );
        if score > best_score {
            best_score = score;
            best = candidate;
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn wsola_similarity(
    input: &[f32],
    channels: usize,
    output: &[f32],
    weights: &[f32],
    output_position: usize,
    candidate: usize,
    overlap: usize,
) -> f64 {
    let mut dot = 0.0_f64;
    let mut output_energy = 0.0_f64;
    let mut input_energy = 0.0_f64;
    for offset in 0..overlap {
        let output_frame = output_position + offset;
        let weight = weights[output_frame];
        if weight <= f32::EPSILON {
            continue;
        }
        for channel in 0..channels {
            let prior = output[output_frame * channels + channel] / weight;
            let next = input[(candidate + offset) * channels + channel];
            dot += f64::from(prior * next);
            output_energy += f64::from(prior * prior);
            input_energy += f64::from(next * next);
        }
    }
    dot / (output_energy * input_energy).sqrt().max(1.0e-20)
}

#[allow(clippy::too_many_arguments)]
fn add_wsola_grain(
    input: &[f32],
    channels: usize,
    input_position: usize,
    output: &mut [f32],
    weights: &mut [f32],
    output_position: usize,
    window: usize,
) {
    let available = window
        .min(weights.len().saturating_sub(output_position))
        .min(input.len() / channels - input_position);
    for offset in 0..available {
        let phase = (offset as f32 + 0.5) / window as f32;
        let weight = (std::f32::consts::PI * phase).sin().powi(2).max(1.0e-6);
        weights[output_position + offset] += weight;
        for channel in 0..channels {
            output[(output_position + offset) * channels + channel] +=
                input[(input_position + offset) * channels + channel] * weight;
        }
    }
}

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

/// Number of simultaneous voices provided by the built-in synthesizer.
pub const SYNTH_VOICE_COUNT: usize = 16;

/// Stable built-in polyphonic synthesizer parameter metadata.
pub const SYNTH_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "waveform",
        name: "Waveform",
        unit: "choice",
        min: 0.0,
        max: 3.0,
        default: 2.0,
        description: "Selects sine, triangle, saw, or square oscillator shape.",
    },
    ParameterMetadata {
        id: "attack_ms",
        name: "Attack",
        unit: "ms",
        min: 0.1,
        max: 5_000.0,
        default: 10.0,
        description: "Controls how quickly a note reaches full level.",
    },
    ParameterMetadata {
        id: "decay_ms",
        name: "Decay",
        unit: "ms",
        min: 1.0,
        max: 5_000.0,
        default: 180.0,
        description: "Controls how quickly a held note reaches its sustain level.",
    },
    ParameterMetadata {
        id: "sustain",
        name: "Sustain",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.7,
        description: "Sets the level maintained while a note is held.",
    },
    ParameterMetadata {
        id: "release_ms",
        name: "Release",
        unit: "ms",
        min: 1.0,
        max: 10_000.0,
        default: 350.0,
        description: "Controls how quickly a released note becomes silent.",
    },
    ParameterMetadata {
        id: "filter_cutoff_hz",
        name: "Filter Cutoff",
        unit: "Hz",
        min: 20.0,
        max: 20_000.0,
        default: 8_000.0,
        description: "Sets the low-pass filter cutoff frequency.",
    },
    ParameterMetadata {
        id: "filter_resonance",
        name: "Filter Resonance",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.1,
        description: "Emphasizes frequencies around the filter cutoff.",
    },
    ParameterMetadata {
        id: "filter_env_amount",
        name: "Filter Envelope",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: 0.25,
        description: "Moves the filter cutoff with the amplitude envelope.",
    },
    ParameterMetadata {
        id: "velocity_sensitivity",
        name: "Velocity Sensitivity",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.8,
        description: "Controls how strongly MIDI velocity changes note volume.",
    },
    ParameterMetadata {
        id: "gain_db",
        name: "Master Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: -12.0,
        description: "Sets the synthesizer output level.",
    },
];

const SYNTH_VOICE_FREE: u8 = u8::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum EnvelopeStage {
    Off,
    Attack,
    Decay,
    Sustain,
    Release,
}

impl EnvelopeStage {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Attack,
            2 => Self::Decay,
            3 => Self::Sustain,
            4 => Self::Release,
            _ => Self::Off,
        }
    }
}

struct SynthVoice {
    note: AtomicU8,
    stage: AtomicU8,
    phase: AtomicU64,
    level: AtomicU64,
    velocity: AtomicU64,
    age: AtomicU64,
    filter_low: AtomicU64,
    filter_band: AtomicU64,
}

impl SynthVoice {
    fn new() -> Self {
        Self {
            note: AtomicU8::new(SYNTH_VOICE_FREE),
            stage: AtomicU8::new(EnvelopeStage::Off as u8),
            phase: AtomicU64::new(0.0_f64.to_bits()),
            level: AtomicU64::new(0.0_f64.to_bits()),
            velocity: AtomicU64::new(0.0_f64.to_bits()),
            age: AtomicU64::new(0),
            filter_low: AtomicU64::new(0.0_f64.to_bits()),
            filter_band: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn reset(&self) {
        self.note.store(SYNTH_VOICE_FREE, Ordering::Relaxed);
        self.stage
            .store(EnvelopeStage::Off as u8, Ordering::Relaxed);
        self.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.velocity.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_band.store(0.0_f64.to_bits(), Ordering::Relaxed);
    }
}

/// Allocation-free, sixteen-voice polyphonic subtractive synthesizer.
///
/// Parameters and voice history are atomic so one immutable compiled graph can
/// receive control changes while its single audio callback advances DSP state.
pub struct PolySynth {
    sample_rate: f64,
    waveform: AtomicU8,
    attack_ms: AtomicU64,
    decay_ms: AtomicU64,
    sustain: AtomicU64,
    release_ms: AtomicU64,
    filter_cutoff_hz: AtomicU64,
    filter_resonance: AtomicU64,
    filter_env_amount: AtomicU64,
    velocity_sensitivity: AtomicU64,
    gain_db: AtomicU64,
    next_age: AtomicU64,
    voices: [SynthVoice; SYNTH_VOICE_COUNT],
}

impl PolySynth {
    /// Creates a silent synthesizer with the documented parameter defaults.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            waveform: AtomicU8::new(2),
            attack_ms: AtomicU64::new(10.0_f64.to_bits()),
            decay_ms: AtomicU64::new(180.0_f64.to_bits()),
            sustain: AtomicU64::new(0.7_f64.to_bits()),
            release_ms: AtomicU64::new(350.0_f64.to_bits()),
            filter_cutoff_hz: AtomicU64::new(8_000.0_f64.to_bits()),
            filter_resonance: AtomicU64::new(0.1_f64.to_bits()),
            filter_env_amount: AtomicU64::new(0.25_f64.to_bits()),
            velocity_sensitivity: AtomicU64::new(0.8_f64.to_bits()),
            gain_db: AtomicU64::new((-12.0_f64).to_bits()),
            next_age: AtomicU64::new(1),
            voices: std::array::from_fn(|_| SynthVoice::new()),
        }
    }

    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if id == "waveform" && (0.0..=3.0).contains(&value) && value.fract() == 0.0 {
            self.waveform.store(value as u8, Ordering::Release);
            return true;
        }
        let target = match id {
            "attack_ms" if (0.1..=5_000.0).contains(&value) => &self.attack_ms,
            "decay_ms" if (1.0..=5_000.0).contains(&value) => &self.decay_ms,
            "sustain" if (0.0..=1.0).contains(&value) => &self.sustain,
            "release_ms" if (1.0..=10_000.0).contains(&value) => &self.release_ms,
            "filter_cutoff_hz" if (20.0..=20_000.0).contains(&value) => &self.filter_cutoff_hz,
            "filter_resonance" if (0.0..=1.0).contains(&value) => &self.filter_resonance,
            "filter_env_amount" if (-1.0..=1.0).contains(&value) => &self.filter_env_amount,
            "velocity_sensitivity" if (0.0..=1.0).contains(&value) => &self.velocity_sensitivity,
            "gain_db" if (-60.0..=12.0).contains(&value) => &self.gain_db,
            _ => return false,
        };
        target.store(value.to_bits(), Ordering::Release);
        true
    }

    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        let value = match id {
            "waveform" => return Some(f64::from(self.waveform.load(Ordering::Acquire))),
            "attack_ms" => &self.attack_ms,
            "decay_ms" => &self.decay_ms,
            "sustain" => &self.sustain,
            "release_ms" => &self.release_ms,
            "filter_cutoff_hz" => &self.filter_cutoff_hz,
            "filter_resonance" => &self.filter_resonance,
            "filter_env_amount" => &self.filter_env_amount,
            "velocity_sensitivity" => &self.velocity_sensitivity,
            "gain_db" => &self.gain_db,
            _ => return None,
        };
        Some(f64::from_bits(value.load(Ordering::Acquire)))
    }

    /// Starts a MIDI note, stealing the oldest active voice when all voices are busy.
    pub fn note_on(&self, note: u8, velocity: u8) {
        if velocity == 0 {
            self.note_off(note);
            return;
        }
        let voice = self
            .voices
            .iter()
            .find(|voice| voice.note.load(Ordering::Acquire) == SYNTH_VOICE_FREE)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .min_by_key(|voice| voice.age.load(Ordering::Acquire))
                    .expect("synth always has voices")
            });
        voice.note.store(note, Ordering::Release);
        voice
            .stage
            .store(EnvelopeStage::Attack as u8, Ordering::Release);
        voice.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice
            .velocity
            .store((f64::from(velocity) / 127.0).to_bits(), Ordering::Relaxed);
        voice.age.store(
            self.next_age.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        voice.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice
            .filter_band
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
    }

    /// Releases the oldest held voice matching a MIDI note number.
    pub fn note_off(&self, note: u8) {
        if let Some(voice) = self
            .voices
            .iter()
            .filter(|voice| {
                voice.note.load(Ordering::Acquire) == note
                    && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                        != EnvelopeStage::Release
            })
            .min_by_key(|voice| voice.age.load(Ordering::Acquire))
        {
            voice
                .stage
                .store(EnvelopeStage::Release as u8, Ordering::Release);
        }
    }

    /// Clears every voice and filter history without changing parameters.
    pub fn reset(&self) {
        for voice in &self.voices {
            voice.reset();
        }
        self.next_age.store(1, Ordering::Relaxed);
    }

    /// Returns the number of voices that have not yet completed their release.
    pub fn active_voice_count(&self) -> usize {
        self.voices
            .iter()
            .filter(|voice| voice.note.load(Ordering::Acquire) != SYNTH_VOICE_FREE)
            .count()
    }

    /// Returns whether any allocated voice currently owns the given MIDI note.
    pub fn has_voice_for_note(&self, note: u8) -> bool {
        self.voices
            .iter()
            .any(|voice| voice.note.load(Ordering::Acquire) == note)
    }

    /// Generates and adds one mono synthesizer sample to a stereo frame.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let attack = envelope_coefficient(self.sample_rate, self.load(&self.attack_ms));
        let decay = envelope_coefficient(self.sample_rate, self.load(&self.decay_ms));
        let sustain = self.load(&self.sustain);
        let release = envelope_coefficient(self.sample_rate, self.load(&self.release_ms));
        let cutoff = self.load(&self.filter_cutoff_hz);
        let resonance = self.load(&self.filter_resonance);
        let env_amount = self.load(&self.filter_env_amount);
        let velocity_sensitivity = self.load(&self.velocity_sensitivity);
        let gain = 10.0_f64.powf(self.load(&self.gain_db) / 20.0);
        let waveform = self.waveform.load(Ordering::Acquire);
        let mut output = 0.0_f64;
        for voice in &self.voices {
            let note = voice.note.load(Ordering::Acquire);
            if note == SYNTH_VOICE_FREE {
                continue;
            }
            let stage = EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire));
            let previous_level = f64::from_bits(voice.level.load(Ordering::Relaxed));
            let (level, next_stage) = match stage {
                EnvelopeStage::Attack => {
                    let level = 1.0 - attack * (1.0 - previous_level);
                    if level >= 0.999 {
                        (1.0, EnvelopeStage::Decay)
                    } else {
                        (level, stage)
                    }
                }
                EnvelopeStage::Decay => {
                    let level = sustain + decay * (previous_level - sustain);
                    if (level - sustain).abs() <= 1.0e-5 {
                        (sustain, EnvelopeStage::Sustain)
                    } else {
                        (level, stage)
                    }
                }
                EnvelopeStage::Sustain => (sustain, stage),
                EnvelopeStage::Release => {
                    let level = release * previous_level;
                    if level <= 1.0e-5 {
                        (0.0, EnvelopeStage::Off)
                    } else {
                        (level, stage)
                    }
                }
                EnvelopeStage::Off => (0.0, stage),
            };
            if next_stage == EnvelopeStage::Off {
                voice.reset();
                continue;
            }
            voice.level.store(level.to_bits(), Ordering::Relaxed);
            if next_stage != stage {
                voice.stage.store(next_stage as u8, Ordering::Relaxed);
            }
            let frequency = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0);
            let phase_delta = (frequency / self.sample_rate).min(0.49);
            let phase = f64::from_bits(voice.phase.load(Ordering::Relaxed));
            let oscillator = oscillator_sample(waveform, phase, phase_delta);
            voice
                .phase
                .store((phase + phase_delta).fract().to_bits(), Ordering::Relaxed);
            let velocity = f64::from_bits(voice.velocity.load(Ordering::Relaxed));
            let velocity_gain = 1.0 - velocity_sensitivity + velocity_sensitivity * velocity;
            let voice_cutoff = (cutoff * 2.0_f64.powf(env_amount * level * 5.0))
                .clamp(20.0, (self.sample_rate * 0.45).min(20_000.0));
            let filtered =
                process_svf(voice, oscillator, self.sample_rate, voice_cutoff, resonance);
            output += filtered * level * velocity_gain;
        }
        let sample = flush_denormal(output * gain) as f32;
        *left += sample;
        *right += sample;
    }

    fn load(&self, value: &AtomicU64) -> f64 {
        f64::from_bits(value.load(Ordering::Acquire))
    }
}

impl StereoProcessor for PolySynth {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        SYNTH_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        PolySynth::set_parameter(self, id, value)
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        PolySynth::parameter(self, id)
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(2) {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }

    fn reset(&mut self) {
        PolySynth::reset(self);
    }
}

fn envelope_coefficient(sample_rate: f64, milliseconds: f64) -> f64 {
    (-1.0 / (sample_rate * milliseconds * 0.001)).exp()
}

fn poly_blep(phase: f64, delta: f64) -> f64 {
    if phase < delta {
        let value = phase / delta;
        value + value - value * value - 1.0
    } else if phase > 1.0 - delta {
        let value = (phase - 1.0) / delta;
        value * value + value + value + 1.0
    } else {
        0.0
    }
}

fn oscillator_sample(waveform: u8, phase: f64, delta: f64) -> f64 {
    match waveform {
        0 => (std::f64::consts::TAU * phase).sin(),
        1 => 1.0 - 4.0 * (phase - 0.5).abs(),
        3 => {
            let mut value = if phase < 0.5 { 1.0 } else { -1.0 };
            value += poly_blep(phase, delta);
            value -= poly_blep((phase + 0.5).fract(), delta);
            value
        }
        _ => 2.0 * phase - 1.0 - poly_blep(phase, delta),
    }
}

fn process_svf(
    voice: &SynthVoice,
    input: f64,
    sample_rate: f64,
    cutoff: f64,
    resonance: f64,
) -> f64 {
    let f = (2.0 * (std::f64::consts::PI * cutoff / sample_rate).sin()).min(0.99);
    let damping = (2.0 - 1.9 * resonance).clamp(0.1, 2.0);
    let mut low = f64::from_bits(voice.filter_low.load(Ordering::Relaxed));
    let mut band = f64::from_bits(voice.filter_band.load(Ordering::Relaxed));
    low += f * band;
    let high = input - low - damping * band;
    band += f * high;
    low = flush_denormal(low);
    band = flush_denormal(band);
    voice.filter_low.store(low.to_bits(), Ordering::Relaxed);
    voice.filter_band.store(band.to_bits(), Ordering::Relaxed);
    low
}

fn flush_denormal(value: f64) -> f64 {
    if value.abs() < 1.0e-20 { 0.0 } else { value }
}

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
    fn synth_allocates_sixteen_voices_then_steals_the_oldest() {
        let synth = PolySynth::new(48_000);
        for note in 0..SYNTH_VOICE_COUNT as u8 {
            synth.note_on(note, 100);
        }
        assert_eq!(synth.active_voice_count(), SYNTH_VOICE_COUNT);
        synth.note_on(64, 100);
        assert_eq!(synth.active_voice_count(), SYNTH_VOICE_COUNT);
        assert!(!synth.has_voice_for_note(0));
        assert!(synth.has_voice_for_note(64));
    }

    #[test]
    fn synth_attack_retrigger_and_release_follow_adsr_state() {
        let synth = PolySynth::new(48_000);
        assert!(synth.set_parameter("attack_ms", 100.0));
        assert!(synth.set_parameter("release_ms", 1.0));
        synth.note_on(60, 100);
        let mut left = 0.0;
        let mut right = 0.0;
        for _ in 0..32 {
            synth.process_frame(&mut left, &mut right);
        }
        synth.note_on(60, 80);
        assert_eq!(synth.active_voice_count(), 2);
        synth.note_off(60);
        for _ in 0..1_000 {
            left = 0.0;
            right = 0.0;
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 1);
        assert!(synth.has_voice_for_note(60));
    }

    #[test]
    fn synth_rendering_is_deterministic() {
        let first = PolySynth::new(48_000);
        let second = PolySynth::new(48_000);
        first.note_on(69, 112);
        second.note_on(69, 112);
        for _ in 0..2_048 {
            let (mut first_left, mut first_right) = (0.0, 0.0);
            let (mut second_left, mut second_right) = (0.0, 0.0);
            first.process_frame(&mut first_left, &mut first_right);
            second.process_frame(&mut second_left, &mut second_right);
            assert_eq!(first_left.to_bits(), second_left.to_bits());
            assert_eq!(first_right.to_bits(), second_right.to_bits());
        }
    }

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

    #[test]
    fn wsola_half_and_double_duration_preserve_sine_pitch() {
        let sample_rate = 48_000_u32;
        let input: Vec<f32> = (0..sample_rate)
            .map(|frame| {
                (std::f64::consts::TAU * 440.0 * f64::from(frame) / f64::from(sample_rate)).sin()
                    as f32
            })
            .collect();
        for factor in [0.5, 2.0] {
            let output = wsola_stretch_interleaved(&input, 1, factor, WsolaQuality::High);
            assert_eq!(
                output.len(),
                (f64::from(sample_rate) * factor).round() as usize
            );
            let frequency = dominant_frequency(&output, sample_rate, 400, 480);
            assert!(
                (frequency - 440.0).abs() <= 2.0,
                "factor={factor} frequency={frequency}"
            );
        }
    }

    #[test]
    fn pitch_shift_one_octave_preserves_duration_and_frequency() {
        let sample_rate = 48_000_u32;
        let input: Vec<f32> = (0..sample_rate)
            .map(|frame| {
                (std::f64::consts::TAU * 440.0 * f64::from(frame) / f64::from(sample_rate)).sin()
                    as f32
            })
            .collect();
        let output = pitch_shift_interleaved(&input, 1, 12.0, WsolaQuality::High);
        assert_eq!(output.len(), input.len());
        let frequency = dominant_frequency(&output, sample_rate, 840, 920);
        assert!((frequency - 880.0).abs() <= 3.0, "frequency={frequency}");
    }

    fn dominant_frequency(samples: &[f32], sample_rate: u32, low: u32, high: u32) -> f64 {
        let start = samples.len() / 4;
        let length = (samples.len() / 2).min(24_000);
        let slice = &samples[start..start + length];
        let mut best_frequency = 0.0;
        let mut best_power = f64::NEG_INFINITY;
        for frequency in low..=high {
            let omega = std::f64::consts::TAU * f64::from(frequency) / f64::from(sample_rate);
            let mut real = 0.0;
            let mut imaginary = 0.0;
            for (index, sample) in slice.iter().enumerate() {
                let phase = omega * index as f64;
                real += f64::from(*sample) * phase.cos();
                imaginary -= f64::from(*sample) * phase.sin();
            }
            let power = real * real + imaginary * imaginary;
            if power > best_power {
                best_power = power;
                best_frequency = f64::from(frequency);
            }
        }
        best_frequency
    }
}
