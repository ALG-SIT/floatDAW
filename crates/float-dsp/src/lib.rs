//! Offline DSP analysis shared by previews and future ML-worker augmentation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

mod drum_synth;
mod sampler;

pub use drum_synth::{
    DRUM_DECAY_FULL_MS, DRUM_PAD_COUNT, DRUM_PARAMETERS, DrumSynth, PadSample, drum_pad_note,
    drum_pad_parameter_prefix, drum_parameter_default,
};
pub use sampler::{
    SAMPLER_DEFAULT_ROOT_NOTE, SAMPLER_PARAMETERS, SAMPLER_VOICE_COUNT, SAMPLER_ZONE_COUNT,
    SAMPLER_ZONE_IDS, Sampler, sampler_parameter_default, sampler_zone_parameter_prefix,
};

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

/// Stable built-in stereo delay parameter metadata.
pub const DELAY_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "time_ms",
        name: "Time",
        unit: "ms",
        min: 1.0,
        max: 2_000.0,
        default: 375.0,
        description: "Sets the free-running delay time.",
    },
    ParameterMetadata {
        id: "sync",
        name: "Tempo Sync",
        unit: "boolean",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Uses the current project tempo and note division.",
    },
    ParameterMetadata {
        id: "division",
        name: "Division",
        unit: "choice",
        min: 0.0,
        max: 11.0,
        default: 6.0,
        description: "Selects 1/16 through one bar, including triplet and dotted values.",
    },
    ParameterMetadata {
        id: "feedback",
        name: "Feedback",
        unit: "normalized",
        min: 0.0,
        max: 0.95,
        default: 0.35,
        description: "Returns delayed sound to the input.",
    },
    ParameterMetadata {
        id: "ping_pong",
        name: "Ping Pong",
        unit: "boolean",
        min: 0.0,
        max: 1.0,
        default: 1.0,
        description: "Cross-feeds the feedback between stereo channels.",
    },
    ParameterMetadata {
        id: "damping_hz",
        name: "Damping",
        unit: "Hz",
        min: 500.0,
        max: 20_000.0,
        default: 8_000.0,
        description: "Low-pass filters each trip around the feedback loop.",
    },
    ParameterMetadata {
        id: "mix",
        name: "Mix",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.3,
        description: "Blends dry and delayed sound.",
    },
];

/// Stable built-in reverberator parameter metadata.
pub const REVERB_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "predelay_ms",
        name: "Predelay",
        unit: "ms",
        min: 0.0,
        max: 200.0,
        default: 20.0,
        description: "Delays the reverberant field after the dry sound.",
    },
    ParameterMetadata {
        id: "room_size",
        name: "Room Size",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.65,
        description: "Controls the decay time of the feedback comb filters.",
    },
    ParameterMetadata {
        id: "damping",
        name: "Damping",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.35,
        description: "Absorbs high frequencies during the decay.",
    },
    ParameterMetadata {
        id: "width",
        name: "Width",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 1.0,
        description: "Controls stereo spread of the reverberant field.",
    },
    ParameterMetadata {
        id: "mix",
        name: "Mix",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.25,
        description: "Blends dry and reverberant sound.",
    },
];

/// Stable built-in lookahead limiter parameter metadata.
pub const LIMITER_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "ceiling_db",
        name: "Ceiling",
        unit: "dBTP",
        min: -24.0,
        max: 0.0,
        default: -1.0,
        description: "Sets the maximum output peak.",
    },
    ParameterMetadata {
        id: "release_ms",
        name: "Release",
        unit: "ms",
        min: 10.0,
        max: 1_000.0,
        default: 100.0,
        description: "Controls how quickly limiting gain returns.",
    },
    ParameterMetadata {
        id: "lookahead_ms",
        name: "Lookahead",
        unit: "ms",
        min: 1.0,
        max: 10.0,
        default: 5.0,
        description: "Delays audio so peaks can be reduced before they arrive.",
    },
];

/// Stable built-in two-times oversampled saturator parameter metadata.
pub const SATURATOR_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "drive_db",
        name: "Drive",
        unit: "dB",
        min: 0.0,
        max: 36.0,
        default: 0.0,
        description: "Drives the soft-clipping transfer curve.",
    },
    ParameterMetadata {
        id: "output_trim_db",
        name: "Output Trim",
        unit: "dB",
        min: -36.0,
        max: 12.0,
        default: 0.0,
        description: "Adjusts level after saturation.",
    },
    ParameterMetadata {
        id: "mix",
        name: "Mix",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 1.0,
        description: "Blends clean and saturated sound.",
    },
];

/// Stable built-in chorus parameter metadata.
pub const CHORUS_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "rate_hz",
        name: "Rate",
        unit: "Hz",
        min: 0.05,
        max: 8.0,
        default: 0.8,
        description: "Sets the modulation speed.",
    },
    ParameterMetadata {
        id: "depth_ms",
        name: "Depth",
        unit: "ms",
        min: 0.1,
        max: 20.0,
        default: 6.0,
        description: "Sets the modulation depth of the delay voices.",
    },
    ParameterMetadata {
        id: "voices",
        name: "Voices",
        unit: "choice",
        min: 2.0,
        max: 3.0,
        default: 3.0,
        description: "Selects two or three phase-offset delay voices.",
    },
    ParameterMetadata {
        id: "mix",
        name: "Mix",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: 0.35,
        description: "Blends dry and chorused sound.",
    },
];

/// Stable built-in hysteretic noise gate parameter metadata.
pub const GATE_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "threshold_db",
        name: "Threshold",
        unit: "dB",
        min: -80.0,
        max: 0.0,
        default: -45.0,
        description: "Sets the level that opens the gate.",
    },
    ParameterMetadata {
        id: "attack_ms",
        name: "Attack",
        unit: "ms",
        min: 0.1,
        max: 100.0,
        default: 2.0,
        description: "Controls how quickly the gate opens.",
    },
    ParameterMetadata {
        id: "hold_ms",
        name: "Hold",
        unit: "ms",
        min: 0.0,
        max: 1_000.0,
        default: 50.0,
        description: "Keeps the gate open after the signal falls.",
    },
    ParameterMetadata {
        id: "release_ms",
        name: "Release",
        unit: "ms",
        min: 5.0,
        max: 2_000.0,
        default: 150.0,
        description: "Controls how quickly the gate closes.",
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
const PITCH_BEND_CENTER: u16 = 8_192;
const PITCH_BEND_RANGE_SEMITONES: f64 = 2.0;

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
    key_down: AtomicBool,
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
            key_down: AtomicBool::new(false),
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
        self.key_down.store(false, Ordering::Relaxed);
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
    pitch_bend: AtomicU32,
    sustain_pedal: AtomicBool,
    mod_wheel: AtomicU8,
    channel_pressure: AtomicU8,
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
            pitch_bend: AtomicU32::new(u32::from(PITCH_BEND_CENTER)),
            sustain_pedal: AtomicBool::new(false),
            mod_wheel: AtomicU8::new(0),
            channel_pressure: AtomicU8::new(0),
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
        voice.key_down.store(true, Ordering::Release);
    }

    /// Releases the oldest held voice matching a MIDI note number.
    pub fn note_off(&self, note: u8) {
        if let Some(voice) = self
            .voices
            .iter()
            .filter(|voice| {
                voice.note.load(Ordering::Acquire) == note
                    && voice.key_down.load(Ordering::Acquire)
                    && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                        != EnvelopeStage::Release
            })
            .min_by_key(|voice| voice.age.load(Ordering::Acquire))
        {
            voice.key_down.store(false, Ordering::Release);
            if !self.sustain_pedal.load(Ordering::Acquire) {
                voice
                    .stage
                    .store(EnvelopeStage::Release as u8, Ordering::Release);
            }
        }
    }

    /// Applies one fourteen-bit MIDI pitch-bend value to every active voice.
    pub fn pitch_bend(&self, value: u16) {
        self.pitch_bend
            .store(u32::from(value.min(16_383)), Ordering::Release);
    }

    /// Applies a supported MIDI controller and harmlessly ignores unknown controllers.
    pub fn control_change(&self, controller: u8, value: u8) {
        let value = value.min(127);
        match controller {
            1 => self.mod_wheel.store(value, Ordering::Release),
            64 => {
                let enabled = value >= 64;
                let was_enabled = self.sustain_pedal.swap(enabled, Ordering::AcqRel);
                if was_enabled && !enabled {
                    for voice in &self.voices {
                        if !voice.key_down.load(Ordering::Acquire)
                            && voice.note.load(Ordering::Acquire) != SYNTH_VOICE_FREE
                            && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                                != EnvelopeStage::Release
                        {
                            voice
                                .stage
                                .store(EnvelopeStage::Release as u8, Ordering::Release);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Stores MIDI channel pressure for forward-compatible controller state.
    pub fn channel_pressure(&self, value: u8) {
        self.channel_pressure
            .store(value.min(127), Ordering::Release);
    }

    /// Clears every voice and filter history without changing parameters or controllers.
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
        let pitch_bend = self.pitch_bend.load(Ordering::Acquire) as u16;
        let bend_semitones = if pitch_bend >= PITCH_BEND_CENTER {
            f64::from(pitch_bend - PITCH_BEND_CENTER) / 8_191.0
        } else {
            -f64::from(PITCH_BEND_CENTER - pitch_bend) / 8_192.0
        } * PITCH_BEND_RANGE_SEMITONES;
        let mod_wheel = f64::from(self.mod_wheel.load(Ordering::Acquire)) / 127.0;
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
            let frequency = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0 + bend_semitones) / 12.0);
            let phase_delta = (frequency / self.sample_rate).min(0.49);
            let phase = f64::from_bits(voice.phase.load(Ordering::Relaxed));
            let oscillator = oscillator_sample(waveform, phase, phase_delta);
            voice
                .phase
                .store((phase + phase_delta).fract().to_bits(), Ordering::Relaxed);
            let velocity = f64::from_bits(voice.velocity.load(Ordering::Relaxed));
            let velocity_gain = 1.0 - velocity_sensitivity + velocity_sensitivity * velocity;
            let voice_cutoff_limit = (self.sample_rate * 0.45).min(20_000.0);
            let voice_cutoff = (cutoff * 2.0_f64.powf(env_amount * level * 5.0 + mod_wheel * 2.0))
                .clamp(20.0_f64.min(voice_cutoff_limit), voice_cutoff_limit);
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
        for frame in samples.as_chunks_mut::<2>().0 {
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
    // Trapezoidal-integrated (TPT) state-variable low-pass after Simper (2013).
    // Unlike the Chamberlin form this is unconditionally stable for every
    // cutoff below Nyquist, so the documented 8 kHz default and the envelope
    // modulated cutoff cannot blow up at 44.1/48 kHz.
    let g = (std::f64::consts::PI * clamp_svf_cutoff(cutoff, 1.0, sample_rate) / sample_rate).tan();
    let k = (2.0 - 1.9 * resonance).clamp(0.1, 2.0);
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    let a3 = g * a2;
    let mut ic1eq = f64::from_bits(voice.filter_band.load(Ordering::Relaxed));
    let mut ic2eq = f64::from_bits(voice.filter_low.load(Ordering::Relaxed));
    let v3 = input - ic2eq;
    let v1 = a1 * ic1eq + a2 * v3;
    let v2 = ic2eq + a2 * ic1eq + a3 * v3;
    ic1eq = flush_denormal(2.0 * v1 - ic1eq);
    ic2eq = flush_denormal(2.0 * v2 - ic2eq);
    voice.filter_band.store(ic1eq.to_bits(), Ordering::Relaxed);
    voice.filter_low.store(ic2eq.to_bits(), Ordering::Relaxed);
    v2
}

/// Clamps a state-variable filter cutoff below Nyquist.
///
/// The lower bound yields to the Nyquist guard at very low sample rates, where a fixed
/// `clamp(minimum, 0.499 * rate)` would panic (minimum above maximum) or push the
/// cutoff past Nyquist and make the filter unstable.
pub(crate) fn clamp_svf_cutoff(cutoff: f64, minimum: f64, sample_rate: f64) -> f64 {
    let maximum = sample_rate * 0.499;
    cutoff.clamp(minimum.min(maximum), maximum)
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
        for frame in samples.as_chunks_mut::<2>().0 {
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
        for frame in samples.as_chunks_mut::<2>().0 {
            let detector = f64::from(frame[0].abs().max(frame[1].abs()));
            let coefficient = if detector > self.envelope {
                attack
            } else {
                release
            };
            self.envelope =
                flush_denormal(coefficient * self.envelope + (1.0 - coefficient) * detector);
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

#[derive(Default)]
struct AtomicFloat {
    bits: AtomicU64,
}

impl AtomicFloat {
    fn new(value: f64) -> Self {
        Self {
            bits: AtomicU64::new(value.to_bits()),
        }
    }

    fn load(&self) -> f64 {
        // Parameters and DSP state are self-contained scalar values. Graph publication and
        // callback hand-off provide the surrounding synchronization; these atomics only prevent
        // torn concurrent control/RT access and therefore require no ordering barrier.
        f64::from_bits(self.bits.load(Ordering::Relaxed))
    }

    fn store(&self, value: f64) {
        self.bits.store(value.to_bits(), Ordering::Relaxed);
    }
}

fn smooth_atomic(current: &AtomicFloat, target: f64, amount: f64) -> f64 {
    let current_value = current.load();
    let next = current_value + (target - current_value) * amount;
    current.store(next);
    next
}

fn valid_parameter(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}

fn atomic_sample_buffer(samples: usize) -> Box<[AtomicU32]> {
    (0..samples)
        .map(|_| AtomicU32::new(0.0_f32.to_bits()))
        .collect()
}

fn atomic_min_f32(target: &AtomicU32, value: f32) {
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let bits = value.to_bits();
    let mut current = target.load(Ordering::Relaxed);
    while value < f32::from_bits(current) {
        match target.compare_exchange_weak(current, bits, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

fn read_interpolated(buffer: &[AtomicU32], position: f64) -> f32 {
    let length = buffer.len();
    let base = position.floor() as usize;
    // Floating rem_euclid may round a value infinitesimally below zero up to `length`.
    let base = if base >= length { base - length } else { base };
    debug_assert!(base < length);
    let next = if base + 1 == length { 0 } else { base + 1 };
    let fraction = (position - position.floor()) as f32;
    let first = f32::from_bits(buffer[base].load(Ordering::Relaxed));
    let second = f32::from_bits(buffer[next].load(Ordering::Relaxed));
    first + (second - first) * fraction
}

#[inline]
fn increment_wrapped(position: usize, length: usize) -> usize {
    if position + 1 == length {
        0
    } else {
        position + 1
    }
}

#[inline]
fn subtract_wrapped(position: usize, offset: usize, length: usize) -> usize {
    if position >= offset {
        position - offset
    } else {
        position + length - offset
    }
}

/// RT-safe stereo feedback delay with tempo synchronization and ping-pong routing.
pub struct StereoDelay {
    sample_rate: f64,
    time_ms: AtomicFloat,
    sync: AtomicBool,
    division: AtomicU8,
    feedback: AtomicFloat,
    ping_pong: AtomicBool,
    damping_hz: AtomicFloat,
    mix: AtomicFloat,
    tempo: AtomicFloat,
    buffer: [Box<[AtomicU32]>; 2],
    position: AtomicUsize,
    damp_state: [AtomicU32; 2],
    current_delay_samples: AtomicFloat,
    current_feedback: AtomicFloat,
    current_mix: AtomicFloat,
    started: AtomicBool,
}

impl StereoDelay {
    /// Creates a delay and preallocates its maximum two-second history.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1);
        let length = (rate as usize).saturating_mul(2).saturating_add(4);
        Self {
            sample_rate: f64::from(rate),
            time_ms: AtomicFloat::new(375.0),
            sync: AtomicBool::new(false),
            division: AtomicU8::new(6),
            feedback: AtomicFloat::new(0.35),
            ping_pong: AtomicBool::new(true),
            damping_hz: AtomicFloat::new(8_000.0),
            mix: AtomicFloat::new(0.3),
            tempo: AtomicFloat::new(120.0),
            buffer: [atomic_sample_buffer(length), atomic_sample_buffer(length)],
            position: AtomicUsize::new(0),
            damp_state: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            current_delay_samples: AtomicFloat::new(f64::from(rate) * 0.375),
            current_feedback: AtomicFloat::new(0.35),
            current_mix: AtomicFloat::new(0.3),
            started: AtomicBool::new(false),
        }
    }

    /// Updates the current project tempo without allocation or locking.
    pub fn set_tempo(&self, bpm: f64) {
        if !valid_parameter(bpm, 1.0, 999.0) || self.tempo.load().to_bits() == bpm.to_bits() {
            return;
        }
        self.tempo.store(bpm);
        if !self.started.load(Ordering::Relaxed) {
            self.current_delay_samples.store(self.delay_samples());
        }
    }

    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "time_ms" if valid_parameter(value, 1.0, 2_000.0) => self.time_ms.store(value),
            "sync" if matches!(value, 0.0 | 1.0) => {
                self.sync.store(value == 1.0, Ordering::Relaxed)
            }
            "division" if valid_parameter(value, 0.0, 11.0) && value.fract() == 0.0 => {
                self.division.store(value as u8, Ordering::Relaxed)
            }
            "feedback" if valid_parameter(value, 0.0, 0.95) => self.feedback.store(value),
            "ping_pong" if matches!(value, 0.0 | 1.0) => {
                self.ping_pong.store(value == 1.0, Ordering::Relaxed)
            }
            "damping_hz" if valid_parameter(value, 500.0, 20_000.0) => self.damping_hz.store(value),
            "mix" if valid_parameter(value, 0.0, 1.0) => self.mix.store(value),
            _ => return false,
        }
        if !self.started.load(Ordering::Relaxed) {
            match id {
                "time_ms" | "sync" | "division" => {
                    self.current_delay_samples.store(self.delay_samples());
                }
                "feedback" => self.current_feedback.store(value),
                "mix" => self.current_mix.store(value),
                _ => {}
            }
        }
        true
    }

    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "time_ms" => Some(self.time_ms.load()),
            "sync" => Some(f64::from(self.sync.load(Ordering::Relaxed))),
            "division" => Some(f64::from(self.division.load(Ordering::Relaxed))),
            "feedback" => Some(self.feedback.load()),
            "ping_pong" => Some(f64::from(self.ping_pong.load(Ordering::Relaxed))),
            "damping_hz" => Some(self.damping_hz.load()),
            "mix" => Some(self.mix.load()),
            _ => None,
        }
    }

    fn delay_samples(&self) -> f64 {
        if self.sync.load(Ordering::Relaxed) {
            const QUARTERS: [f64; 12] = [
                1.0 / 6.0,
                0.25,
                0.375,
                1.0 / 3.0,
                0.5,
                0.75,
                2.0 / 3.0,
                1.0,
                1.5,
                2.0,
                3.0,
                4.0,
            ];
            let division =
                usize::from(self.division.load(Ordering::Relaxed)).min(QUARTERS.len() - 1);
            (self.sample_rate * 60.0 / self.tempo.load() * QUARTERS[division])
                .clamp(1.0, self.sample_rate * 2.0)
        } else {
            self.time_ms.load() * self.sample_rate * 0.001
        }
    }

    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let length = self.buffer[0].len();
        let position = self.position.load(Ordering::Relaxed);
        self.started.store(true, Ordering::Relaxed);
        let delay_samples = smooth_atomic(&self.current_delay_samples, self.delay_samples(), 0.002);
        let read = (position as f64 - delay_samples).rem_euclid(length as f64);
        let delayed = [
            read_interpolated(&self.buffer[0], read),
            read_interpolated(&self.buffer[1], read),
        ];
        let coefficient =
            (-2.0 * std::f64::consts::PI * self.damping_hz.load() / self.sample_rate).exp() as f32;
        let mut damped = [0.0; 2];
        for channel in 0..2 {
            let previous = f32::from_bits(self.damp_state[channel].load(Ordering::Relaxed));
            damped[channel] =
                flush_denormal_f32((1.0 - coefficient) * delayed[channel] + coefficient * previous);
            self.damp_state[channel].store(damped[channel].to_bits(), Ordering::Relaxed);
        }
        let feedback = smooth_atomic(&self.current_feedback, self.feedback.load(), 0.002) as f32;
        let input = [*left, *right];
        let ping_pong = self.ping_pong.load(Ordering::Relaxed);
        for channel in 0..2 {
            let source = if ping_pong {
                damped[1 - channel]
            } else {
                damped[channel]
            };
            self.buffer[channel][position].store(
                flush_denormal_f32(input[channel] + source * feedback).to_bits(),
                Ordering::Relaxed,
            );
        }
        let mix = smooth_atomic(&self.current_mix, self.mix.load(), 0.002) as f32;
        *left = flush_denormal_f32(input[0] * (1.0 - mix) + delayed[0] * mix);
        *right = flush_denormal_f32(input[1] * (1.0 - mix) + delayed[1] * mix);
        self.position
            .store(increment_wrapped(position, length), Ordering::Relaxed);
    }

    /// Clears delay and filter history without changing parameters.
    pub fn reset(&self) {
        for channel in &self.buffer {
            for sample in channel.iter() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        for state in &self.damp_state {
            state.store(0, Ordering::Relaxed);
        }
        self.position.store(0, Ordering::Relaxed);
        self.current_delay_samples.store(self.delay_samples());
        self.current_feedback.store(self.feedback.load());
        self.current_mix.store(self.mix.load());
        self.started.store(false, Ordering::Relaxed);
    }
}

impl StereoProcessor for StereoDelay {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        DELAY_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        StereoDelay::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        StereoDelay::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        StereoDelay::reset(self);
    }
}

struct ReverbLine {
    buffer: Box<[AtomicU32]>,
    position: AtomicUsize,
    filter: AtomicU32,
}

impl ReverbLine {
    fn new(length: usize) -> Self {
        Self {
            buffer: atomic_sample_buffer(length.max(1)),
            position: AtomicUsize::new(0),
            filter: AtomicU32::new(0),
        }
    }
    fn comb(&self, input: f32, feedback: f32, damping: f32) -> f32 {
        let position = self.position.load(Ordering::Relaxed);
        let output = f32::from_bits(self.buffer[position].load(Ordering::Relaxed));
        let prior = f32::from_bits(self.filter.load(Ordering::Relaxed));
        let filtered = flush_denormal_f32(output * (1.0 - damping) + prior * damping);
        self.filter.store(filtered.to_bits(), Ordering::Relaxed);
        self.buffer[position].store(
            flush_denormal_f32(input + filtered * feedback).to_bits(),
            Ordering::Relaxed,
        );
        self.position.store(
            increment_wrapped(position, self.buffer.len()),
            Ordering::Relaxed,
        );
        output
    }
    fn allpass(&self, input: f32) -> f32 {
        let position = self.position.load(Ordering::Relaxed);
        let buffered = f32::from_bits(self.buffer[position].load(Ordering::Relaxed));
        let output = buffered - input;
        self.buffer[position].store(
            flush_denormal_f32(input + buffered * 0.5).to_bits(),
            Ordering::Relaxed,
        );
        self.position.store(
            increment_wrapped(position, self.buffer.len()),
            Ordering::Relaxed,
        );
        output
    }
    fn reset(&self) {
        for sample in self.buffer.iter() {
            sample.store(0, Ordering::Relaxed);
        }
        self.position.store(0, Ordering::Relaxed);
        self.filter.store(0, Ordering::Relaxed);
    }
}

/// RT-safe Freeverb-style stereo reverberator.
pub struct Reverb {
    predelay_ms: AtomicFloat,
    room_size: AtomicFloat,
    damping: AtomicFloat,
    width: AtomicFloat,
    mix: AtomicFloat,
    sample_rate: f64,
    predelay: [Box<[AtomicU32]>; 2],
    predelay_position: AtomicUsize,
    combs: [[ReverbLine; 8]; 2],
    allpasses: [[ReverbLine; 4]; 2],
    current_predelay_ms: AtomicFloat,
    current_room_size: AtomicFloat,
    current_damping: AtomicFloat,
    current_width: AtomicFloat,
    current_mix: AtomicFloat,
    started: AtomicBool,
}

impl Reverb {
    /// Creates and prepares a Freeverb network for the requested rate.
    pub fn new(sample_rate: u32) -> Self {
        const COMB: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const ALLPASS: [usize; 4] = [556, 441, 341, 225];
        let rate = sample_rate.max(1);
        let scale = f64::from(rate) / 44_100.0;
        let predelay_len = (f64::from(rate) * 0.2).ceil() as usize + 2;
        Self {
            predelay_ms: AtomicFloat::new(20.0),
            room_size: AtomicFloat::new(0.65),
            damping: AtomicFloat::new(0.35),
            width: AtomicFloat::new(1.0),
            mix: AtomicFloat::new(0.25),
            sample_rate: f64::from(rate),
            predelay: [
                atomic_sample_buffer(predelay_len),
                atomic_sample_buffer(predelay_len),
            ],
            predelay_position: AtomicUsize::new(0),
            combs: std::array::from_fn(|channel| {
                std::array::from_fn(|index| {
                    ReverbLine::new(((COMB[index] + channel * 23) as f64 * scale).round() as usize)
                })
            }),
            allpasses: std::array::from_fn(|channel| {
                std::array::from_fn(|index| {
                    ReverbLine::new(
                        ((ALLPASS[index] + channel * 23) as f64 * scale).round() as usize
                    )
                })
            }),
            current_predelay_ms: AtomicFloat::new(20.0),
            current_room_size: AtomicFloat::new(0.65),
            current_damping: AtomicFloat::new(0.35),
            current_width: AtomicFloat::new(1.0),
            current_mix: AtomicFloat::new(0.25),
            started: AtomicBool::new(false),
        }
    }
    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "predelay_ms" if valid_parameter(value, 0.0, 200.0) => self.predelay_ms.store(value),
            "room_size" if valid_parameter(value, 0.0, 1.0) => self.room_size.store(value),
            "damping" if valid_parameter(value, 0.0, 1.0) => self.damping.store(value),
            "width" if valid_parameter(value, 0.0, 1.0) => self.width.store(value),
            "mix" if valid_parameter(value, 0.0, 1.0) => self.mix.store(value),
            _ => return false,
        }
        if !self.started.load(Ordering::Relaxed) {
            match id {
                "predelay_ms" => self.current_predelay_ms.store(value),
                "room_size" => self.current_room_size.store(value),
                "damping" => self.current_damping.store(value),
                "width" => self.current_width.store(value),
                "mix" => self.current_mix.store(value),
                _ => {}
            }
        }
        true
    }
    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "predelay_ms" => Some(self.predelay_ms.load()),
            "room_size" => Some(self.room_size.load()),
            "damping" => Some(self.damping.load()),
            "width" => Some(self.width.load()),
            "mix" => Some(self.mix.load()),
            _ => None,
        }
    }
    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let input = [*left, *right];
        self.started.store(true, Ordering::Relaxed);
        let position = self.predelay_position.load(Ordering::Relaxed);
        let predelay_ms = smooth_atomic(&self.current_predelay_ms, self.predelay_ms.load(), 0.002);
        let delay = (predelay_ms * self.sample_rate * 0.001).round() as usize;
        let predelay_len = self.predelay[0].len();
        let read = subtract_wrapped(position, delay.min(predelay_len - 1), predelay_len);
        let mut wet = [0.0; 2];
        let room_size = smooth_atomic(&self.current_room_size, self.room_size.load(), 0.002);
        let damping = smooth_atomic(&self.current_damping, self.damping.load(), 0.002);
        let feedback = (0.72 + room_size * 0.25) as f32;
        let damping = (damping * 0.75) as f32;
        for channel in 0..2 {
            self.predelay[channel][position].store(input[channel].to_bits(), Ordering::Relaxed);
            let predelayed =
                f32::from_bits(self.predelay[channel][read].load(Ordering::Relaxed)) * 0.015;
            for comb in &self.combs[channel] {
                wet[channel] += comb.comb(predelayed, feedback, damping);
            }
            for allpass in &self.allpasses[channel] {
                wet[channel] = allpass.allpass(wet[channel]);
            }
        }
        self.predelay_position
            .store(increment_wrapped(position, predelay_len), Ordering::Relaxed);
        let width = smooth_atomic(&self.current_width, self.width.load(), 0.002) as f32;
        let spread = [
            wet[0] * (0.5 + 0.5 * width) + wet[1] * (0.5 - 0.5 * width),
            wet[1] * (0.5 + 0.5 * width) + wet[0] * (0.5 - 0.5 * width),
        ];
        let mix = smooth_atomic(&self.current_mix, self.mix.load(), 0.002) as f32;
        *left = flush_denormal_f32(input[0] * (1.0 - mix) + spread[0] * mix);
        *right = flush_denormal_f32(input[1] * (1.0 - mix) + spread[1] * mix);
    }
    /// Clears all reverberation history without changing parameters.
    pub fn reset(&self) {
        for channel in &self.predelay {
            for sample in channel.iter() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        for channel in &self.combs {
            for line in channel {
                line.reset();
            }
        }
        for channel in &self.allpasses {
            for line in channel {
                line.reset();
            }
        }
        self.predelay_position.store(0, Ordering::Relaxed);
        self.current_predelay_ms.store(self.predelay_ms.load());
        self.current_room_size.store(self.room_size.load());
        self.current_damping.store(self.damping.load());
        self.current_width.store(self.width.load());
        self.current_mix.store(self.mix.load());
        self.started.store(false, Ordering::Relaxed);
    }
}

impl StereoProcessor for Reverb {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        REVERB_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Reverb::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        Reverb::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        Reverb::reset(self);
    }
}

/// RT-safe stereo lookahead limiter.
pub struct Limiter {
    sample_rate: u32,
    ceiling_db: AtomicFloat,
    release_ms: AtomicFloat,
    lookahead_ms: AtomicFloat,
    audio: [Box<[AtomicU32]>; 2],
    gain: Box<[AtomicU32]>,
    position: AtomicUsize,
    smoothed_gain: AtomicU32,
    previous: [AtomicU32; 2],
    minimum_reduction_gain: AtomicU32,
}

impl Limiter {
    /// Creates a limiter with storage for ten milliseconds of lookahead.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1);
        let length = ((f64::from(rate) * 0.01).ceil() as usize).saturating_add(2);
        Self {
            sample_rate: rate,
            ceiling_db: AtomicFloat::new(-1.0),
            release_ms: AtomicFloat::new(100.0),
            lookahead_ms: AtomicFloat::new(5.0),
            audio: [atomic_sample_buffer(length), atomic_sample_buffer(length)],
            // Gain history not yet written by the lookahead reads as "no reduction",
            // matching `reset`; zero would report full reduction to the meter.
            // Gain history not yet written by the lookahead reads as "no reduction",
            // matching `reset`; zero would report full reduction to the meter.
            gain: (0..length)
                .map(|_| AtomicU32::new(1.0_f32.to_bits()))
                .collect(),
            position: AtomicUsize::new(0),
            smoothed_gain: AtomicU32::new(1.0_f32.to_bits()),
            previous: std::array::from_fn(|_| AtomicU32::new(0)),
            minimum_reduction_gain: AtomicU32::new(1.0_f32.to_bits()),
        }
    }
    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "ceiling_db" if valid_parameter(value, -24.0, 0.0) => self.ceiling_db.store(value),
            "release_ms" if valid_parameter(value, 10.0, 1_000.0) => self.release_ms.store(value),
            "lookahead_ms" if valid_parameter(value, 1.0, 10.0) => self.lookahead_ms.store(value),
            _ => return false,
        }
        true
    }
    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "ceiling_db" => Some(self.ceiling_db.load()),
            "release_ms" => Some(self.release_ms.load()),
            "lookahead_ms" => Some(self.lookahead_ms.load()),
            _ => None,
        }
    }
    /// Returns the configured lookahead latency in samples.
    pub fn latency_samples(&self) -> u32 {
        (self.lookahead_ms.load() * f64::from(self.sample_rate) * 0.001).round() as u32
    }
    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let length = self.audio[0].len();
        let position = self.position.load(Ordering::Relaxed);
        let delay = self.latency_samples() as usize;
        let read = subtract_wrapped(position, delay.min(length - 1), length);
        let input = [*left, *right];
        let ceiling = db_to_linear(self.ceiling_db.load());
        let midpoint = [
            (input[0] + f32::from_bits(self.previous[0].load(Ordering::Relaxed))) * 0.5,
            (input[1] + f32::from_bits(self.previous[1].load(Ordering::Relaxed))) * 0.5,
        ];
        let peak = input[0]
            .abs()
            .max(input[1].abs())
            .max(midpoint[0].abs())
            .max(midpoint[1].abs());
        let required = if peak > ceiling { ceiling / peak } else { 1.0 };
        let prior_gain = f32::from_bits(self.smoothed_gain.load(Ordering::Relaxed));
        let release = time_coefficient(f64::from(self.sample_rate), self.release_ms.load()) as f32;
        let smoothed = if required < prior_gain {
            required
        } else {
            required + release * (prior_gain - required)
        };
        self.smoothed_gain
            .store(smoothed.to_bits(), Ordering::Relaxed);
        self.gain[position].store(required.min(smoothed).to_bits(), Ordering::Relaxed);
        for (channel, sample) in input.into_iter().enumerate() {
            self.audio[channel][position].store(sample.to_bits(), Ordering::Relaxed);
            self.previous[channel].store(sample.to_bits(), Ordering::Relaxed);
        }
        let delayed_gain = f32::from_bits(self.gain[read].load(Ordering::Relaxed));
        atomic_min_f32(&self.minimum_reduction_gain, delayed_gain);
        *left = flush_denormal_f32(
            (f32::from_bits(self.audio[0][read].load(Ordering::Relaxed)) * delayed_gain)
                .clamp(-ceiling, ceiling),
        );
        *right = flush_denormal_f32(
            (f32::from_bits(self.audio[1][read].load(Ordering::Relaxed)) * delayed_gain)
                .clamp(-ceiling, ceiling),
        );
        self.position
            .store(increment_wrapped(position, length), Ordering::Relaxed);
    }
    /// Drains the strongest applied linear gain reduction since the previous call.
    pub fn take_gain_reduction(&self) -> f32 {
        f32::from_bits(
            self.minimum_reduction_gain
                .swap(1.0_f32.to_bits(), Ordering::AcqRel),
        )
    }
    /// Clears lookahead and detector history without changing parameters.
    pub fn reset(&self) {
        for channel in &self.audio {
            for sample in channel.iter() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        for gain in self.gain.iter() {
            gain.store(1.0_f32.to_bits(), Ordering::Relaxed);
        }
        self.position.store(0, Ordering::Relaxed);
        self.smoothed_gain
            .store(1.0_f32.to_bits(), Ordering::Relaxed);
        for previous in &self.previous {
            previous.store(0, Ordering::Relaxed);
        }
        self.minimum_reduction_gain
            .store(1.0_f32.to_bits(), Ordering::Relaxed);
    }
}

impl StereoProcessor for Limiter {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        LIMITER_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Limiter::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        Limiter::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        Limiter::reset(self);
    }
}

/// RT-safe two-times oversampled tanh soft clipper.
pub struct Saturator {
    drive_db: AtomicFloat,
    output_trim_db: AtomicFloat,
    mix: AtomicFloat,
    previous_input: [AtomicU32; 2],
    previous_wet: [AtomicU32; 2],
    current_drive_db: AtomicFloat,
    current_trim_db: AtomicFloat,
    current_mix: AtomicFloat,
    started: AtomicBool,
}

impl Saturator {
    /// Creates a transparent saturator.
    pub fn new(_sample_rate: u32) -> Self {
        Self {
            drive_db: AtomicFloat::new(0.0),
            output_trim_db: AtomicFloat::new(0.0),
            mix: AtomicFloat::new(1.0),
            previous_input: std::array::from_fn(|_| AtomicU32::new(0)),
            previous_wet: std::array::from_fn(|_| AtomicU32::new(0)),
            current_drive_db: AtomicFloat::new(0.0),
            current_trim_db: AtomicFloat::new(0.0),
            current_mix: AtomicFloat::new(1.0),
            started: AtomicBool::new(false),
        }
    }
    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "drive_db" if valid_parameter(value, 0.0, 36.0) => self.drive_db.store(value),
            "output_trim_db" if valid_parameter(value, -36.0, 12.0) => {
                self.output_trim_db.store(value)
            }
            "mix" if valid_parameter(value, 0.0, 1.0) => self.mix.store(value),
            _ => return false,
        }
        if !self.started.load(Ordering::Relaxed) {
            match id {
                "drive_db" => self.current_drive_db.store(value),
                "output_trim_db" => self.current_trim_db.store(value),
                "mix" => self.current_mix.store(value),
                _ => {}
            }
        }
        true
    }
    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "drive_db" => Some(self.drive_db.load()),
            "output_trim_db" => Some(self.output_trim_db.load()),
            "mix" => Some(self.mix.load()),
            _ => None,
        }
    }
    /// Processes one stereo frame using linear upsampling and half-band averaging.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        self.started.store(true, Ordering::Relaxed);
        let drive_db = smooth_atomic(&self.current_drive_db, self.drive_db.load(), 0.002);
        let amount = (drive_db / 36.0) as f32;
        let drive = db_to_linear(drive_db);
        let trim = db_to_linear(smooth_atomic(
            &self.current_trim_db,
            self.output_trim_db.load(),
            0.002,
        ));
        let mix = smooth_atomic(&self.current_mix, self.mix.load(), 0.002) as f32;
        for (channel, sample) in [left, right].into_iter().enumerate() {
            let dry = *sample;
            let prior = f32::from_bits(self.previous_input[channel].load(Ordering::Relaxed));
            let midpoint = (prior + dry) * 0.5;
            let shape = |value: f32| {
                let saturated = (value * drive).tanh() / drive.max(1.0).tanh();
                value * (1.0 - amount) + saturated * amount
            };
            let oversampled = 0.5 * (shape(midpoint) + shape(dry));
            let prior_wet = f32::from_bits(self.previous_wet[channel].load(Ordering::Relaxed));
            let wet = if drive_db <= f64::EPSILON {
                dry * trim
            } else {
                0.5 * (oversampled + prior_wet) * trim
            };
            self.previous_input[channel].store(dry.to_bits(), Ordering::Relaxed);
            self.previous_wet[channel].store(oversampled.to_bits(), Ordering::Relaxed);
            *sample = flush_denormal_f32(dry * (1.0 - mix) + wet * mix);
        }
    }
    /// Clears oversampling filter history without changing parameters.
    pub fn reset(&self) {
        for state in self.previous_input.iter().chain(self.previous_wet.iter()) {
            state.store(0, Ordering::Relaxed);
        }
        self.current_drive_db.store(self.drive_db.load());
        self.current_trim_db.store(self.output_trim_db.load());
        self.current_mix.store(self.mix.load());
        self.started.store(false, Ordering::Relaxed);
    }
}

impl StereoProcessor for Saturator {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        SATURATOR_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Saturator::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        Saturator::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        Saturator::reset(self);
    }
}

/// RT-safe multi-voice modulated stereo chorus.
pub struct Chorus {
    sample_rate: f64,
    rate_hz: AtomicFloat,
    depth_ms: AtomicFloat,
    voices: AtomicU8,
    mix: AtomicFloat,
    buffer: [Box<[AtomicU32]>; 2],
    position: AtomicUsize,
    phase: AtomicU64,
    current_rate_hz: AtomicFloat,
    current_depth_ms: AtomicFloat,
    current_mix: AtomicFloat,
    started: AtomicBool,
}

impl Chorus {
    /// Creates a chorus and preallocates its modulation delay.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1);
        let length = (f64::from(rate) * 0.05).ceil() as usize + 4;
        Self {
            sample_rate: f64::from(rate),
            rate_hz: AtomicFloat::new(0.8),
            depth_ms: AtomicFloat::new(6.0),
            voices: AtomicU8::new(3),
            mix: AtomicFloat::new(0.35),
            buffer: [atomic_sample_buffer(length), atomic_sample_buffer(length)],
            position: AtomicUsize::new(0),
            phase: AtomicU64::new(0),
            current_rate_hz: AtomicFloat::new(0.8),
            current_depth_ms: AtomicFloat::new(6.0),
            current_mix: AtomicFloat::new(0.35),
            started: AtomicBool::new(false),
        }
    }
    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "rate_hz" if valid_parameter(value, 0.05, 8.0) => self.rate_hz.store(value),
            "depth_ms" if valid_parameter(value, 0.1, 20.0) => self.depth_ms.store(value),
            "voices" if matches!(value, 2.0 | 3.0) => {
                self.voices.store(value as u8, Ordering::Relaxed)
            }
            "mix" if valid_parameter(value, 0.0, 1.0) => self.mix.store(value),
            _ => return false,
        }
        if !self.started.load(Ordering::Relaxed) {
            match id {
                "rate_hz" => self.current_rate_hz.store(value),
                "depth_ms" => self.current_depth_ms.store(value),
                "mix" => self.current_mix.store(value),
                _ => {}
            }
        }
        true
    }
    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "rate_hz" => Some(self.rate_hz.load()),
            "depth_ms" => Some(self.depth_ms.load()),
            "voices" => Some(f64::from(self.voices.load(Ordering::Relaxed))),
            "mix" => Some(self.mix.load()),
            _ => None,
        }
    }
    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let length = self.buffer[0].len();
        self.started.store(true, Ordering::Relaxed);
        let position = self.position.load(Ordering::Relaxed);
        let input = [*left, *right];
        for (channel, sample) in input.iter().copied().enumerate() {
            self.buffer[channel][position].store(sample.to_bits(), Ordering::Relaxed);
        }
        let phase = f64::from_bits(self.phase.load(Ordering::Relaxed));
        let voice_count = usize::from(self.voices.load(Ordering::Relaxed));
        let depth = smooth_atomic(&self.current_depth_ms, self.depth_ms.load(), 0.002)
            * self.sample_rate
            * 0.001;
        let base = self.sample_rate * 0.012;
        let mut wet = [0.0; 2];
        for voice in 0..voice_count {
            for (channel, wet_channel) in wet.iter_mut().enumerate() {
                let offset = (voice as f64 / voice_count as f64 + channel as f64 * 0.25).fract();
                let modulation = (std::f64::consts::TAU * (phase + offset)).sin();
                let delay =
                    (base + depth * (0.5 + 0.5 * modulation)).clamp(1.0, length as f64 - 2.0);
                let read = (position as f64 - delay).rem_euclid(length as f64);
                *wet_channel += read_interpolated(&self.buffer[channel], read) / voice_count as f32;
            }
        }
        let mix = smooth_atomic(&self.current_mix, self.mix.load(), 0.002) as f32;
        *left = flush_denormal_f32(input[0] * (1.0 - mix) + wet[0] * mix);
        *right = flush_denormal_f32(input[1] * (1.0 - mix) + wet[1] * mix);
        self.phase.store(
            (phase
                + smooth_atomic(&self.current_rate_hz, self.rate_hz.load(), 0.002)
                    / self.sample_rate)
                .fract()
                .to_bits(),
            Ordering::Relaxed,
        );
        self.position
            .store(increment_wrapped(position, length), Ordering::Relaxed);
    }
    /// Clears delay and LFO history without changing parameters.
    pub fn reset(&self) {
        for channel in &self.buffer {
            for sample in channel.iter() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        self.position.store(0, Ordering::Relaxed);
        self.phase.store(0, Ordering::Relaxed);
        self.current_rate_hz.store(self.rate_hz.load());
        self.current_depth_ms.store(self.depth_ms.load());
        self.current_mix.store(self.mix.load());
        self.started.store(false, Ordering::Relaxed);
    }
}

impl StereoProcessor for Chorus {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        CHORUS_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Chorus::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        Chorus::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        Chorus::reset(self);
    }
}

/// RT-safe hysteretic stereo noise gate.
pub struct NoiseGate {
    sample_rate: f64,
    threshold_db: AtomicFloat,
    attack_ms: AtomicFloat,
    hold_ms: AtomicFloat,
    release_ms: AtomicFloat,
    envelope: AtomicU32,
    gain: AtomicU32,
    open: AtomicBool,
    hold_remaining: AtomicU32,
    minimum_reduction_gain: AtomicU32,
}

impl NoiseGate {
    /// Creates a closed gate with the documented defaults.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            threshold_db: AtomicFloat::new(-45.0),
            attack_ms: AtomicFloat::new(2.0),
            hold_ms: AtomicFloat::new(50.0),
            release_ms: AtomicFloat::new(150.0),
            envelope: AtomicU32::new(0),
            gain: AtomicU32::new(0),
            open: AtomicBool::new(false),
            hold_remaining: AtomicU32::new(0),
            minimum_reduction_gain: AtomicU32::new(1.0_f32.to_bits()),
        }
    }
    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "threshold_db" if valid_parameter(value, -80.0, 0.0) => self.threshold_db.store(value),
            "attack_ms" if valid_parameter(value, 0.1, 100.0) => self.attack_ms.store(value),
            "hold_ms" if valid_parameter(value, 0.0, 1_000.0) => self.hold_ms.store(value),
            "release_ms" if valid_parameter(value, 5.0, 2_000.0) => self.release_ms.store(value),
            _ => return false,
        }
        true
    }
    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "threshold_db" => Some(self.threshold_db.load()),
            "attack_ms" => Some(self.attack_ms.load()),
            "hold_ms" => Some(self.hold_ms.load()),
            "release_ms" => Some(self.release_ms.load()),
            _ => None,
        }
    }
    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let detector = left.abs().max(right.abs());
        let previous_envelope = f32::from_bits(self.envelope.load(Ordering::Relaxed));
        let detector_coefficient = time_coefficient(
            self.sample_rate,
            if detector > previous_envelope {
                0.2
            } else {
                10.0
            },
        ) as f32;
        let envelope = flush_denormal_f32(
            detector_coefficient * previous_envelope + (1.0 - detector_coefficient) * detector,
        );
        self.envelope.store(envelope.to_bits(), Ordering::Relaxed);
        let open_level = db_to_linear(self.threshold_db.load());
        let close_level = open_level * db_to_linear(-3.0);
        let mut open = self.open.load(Ordering::Relaxed);
        if envelope >= open_level {
            open = true;
            self.hold_remaining.store(
                (self.hold_ms.load() * self.sample_rate * 0.001).round() as u32,
                Ordering::Relaxed,
            );
        } else if open && envelope < close_level {
            let remaining = self.hold_remaining.load(Ordering::Relaxed);
            if remaining > 0 {
                self.hold_remaining.store(remaining - 1, Ordering::Relaxed);
            } else {
                open = false;
            }
        }
        self.open.store(open, Ordering::Relaxed);
        let target = if open { 1.0 } else { 0.0 };
        let prior_gain = f32::from_bits(self.gain.load(Ordering::Relaxed));
        let coefficient = time_coefficient(
            self.sample_rate,
            if target > prior_gain {
                self.attack_ms.load()
            } else {
                self.release_ms.load()
            },
        ) as f32;
        let gain = flush_denormal_f32(target + coefficient * (prior_gain - target));
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        atomic_min_f32(&self.minimum_reduction_gain, gain);
        *left = flush_denormal_f32(*left * gain);
        *right = flush_denormal_f32(*right * gain);
    }
    /// Drains the strongest applied linear gain reduction since the previous call.
    pub fn take_gain_reduction(&self) -> f32 {
        f32::from_bits(
            self.minimum_reduction_gain
                .swap(1.0_f32.to_bits(), Ordering::AcqRel),
        )
    }
    /// Clears detector and gain history without changing parameters.
    pub fn reset(&self) {
        self.envelope.store(0, Ordering::Relaxed);
        self.gain.store(0, Ordering::Relaxed);
        self.open.store(false, Ordering::Relaxed);
        self.hold_remaining.store(0, Ordering::Relaxed);
        self.minimum_reduction_gain
            .store(1.0_f32.to_bits(), Ordering::Relaxed);
    }
}

impl StereoProcessor for NoiseGate {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        GATE_PARAMETERS
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        NoiseGate::set_parameter(self, id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        NoiseGate::parameter(self, id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }
    fn reset(&mut self) {
        NoiseGate::reset(self);
    }
}

fn flush_denormal_f32(value: f32) -> f32 {
    if value.abs() < 1.0e-20 { 0.0 } else { value }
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
        self.state =
            flush_denormal_f32((1.0 - self.coefficient) * input + self.coefficient * self.state);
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
    /// Four-times oversampled true peak of the loudest channel in dBTP.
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
    /// Intervals where every channel stays below -60 dBFS for at least 100 ms.
    pub silence: Vec<FrameRange>,
    /// Intervals where any channel has at least three consecutive full-scale samples.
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
        loudness: wants_loudness.then(|| loudness(&mono, samples, channel_count, sample_rate)),
        spectrum: wants_spectrum.then(|| spectrum(&mono, sample_rate)),
        diagnostics: wants_diagnostics.then(|| diagnostics(samples, channel_count, sample_rate)),
        embedding: None,
    }
}

fn downmix(samples: &[f32], channels: usize) -> Vec<f64> {
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().map(|sample| f64::from(*sample)).sum::<f64>() / channels as f64)
        .collect()
}

fn loudness(
    mono: &[f64],
    interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
) -> LoudnessSummary {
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
    // Peaks are per channel: a downmix hides a hard-panned or anti-phase peak.
    let true_peak = true_peak_linear(interleaved, channels);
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

/// Input frames on each side of an interpolated point in the true-peak interpolator.
const TRUE_PEAK_HALF_TAPS: usize = 12;
/// Oversampling factor of the true-peak meter (BS.1770-4 Annex 2).
const TRUE_PEAK_OVERSAMPLING: usize = 4;

/// Returns the highest absolute sample value of any channel after four-times
/// oversampling.
///
/// The intermediate points are reconstructed with a Hann-windowed sinc
/// interpolator (24 taps per phase, flat within 0.05 dB up to 0.4 fs). Linear
/// interpolation cannot be used: a straight line between two samples never exceeds
/// its endpoints, so it would only ever report the sample peak.
fn true_peak_linear(samples: &[f32], channels: usize) -> f64 {
    const TAPS: usize = 2 * TRUE_PEAK_HALF_TAPS;
    let frames = samples.len() / channels;
    let phases: Vec<[f64; TAPS]> = (1..TRUE_PEAK_OVERSAMPLING)
        .map(|phase| {
            let offset = phase as f64 / TRUE_PEAK_OVERSAMPLING as f64;
            std::array::from_fn(|tap| {
                // Tap `tap` reads input frame `frame + 1 - HALF_TAPS + tap`.
                let distance = offset + TRUE_PEAK_HALF_TAPS as f64 - 1.0 - tap as f64;
                let normalized = distance / TRUE_PEAK_HALF_TAPS as f64;
                let window = 0.5 + 0.5 * (std::f64::consts::PI * normalized).cos();
                let x = std::f64::consts::PI * distance;
                let sinc = if x.abs() < 1.0e-12 { 1.0 } else { x.sin() / x };
                sinc * window
            })
        })
        .collect();
    let mut peak = 0.0_f64;
    for channel in 0..channels {
        let read = |frame: usize| f64::from(samples[frame * channels + channel]);
        for frame in 0..frames {
            peak = peak.max(read(frame).abs());
            if frame + 1 >= frames {
                continue;
            }
            let first = (frame + 1).saturating_sub(TRUE_PEAK_HALF_TAPS);
            let last = (frame + TRUE_PEAK_HALF_TAPS).min(frames - 1);
            for kernel in &phases {
                let mut value = 0.0;
                for input in first..=last {
                    value += read(input) * kernel[input + TRUE_PEAK_HALF_TAPS - 1 - frame];
                }
                peak = peak.max(value.abs());
            }
        }
    }
    peak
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

/// Reports silence only where every channel is quiet and clipping wherever any
/// channel clips, so a clipped or silent channel is not masked by the downmix.
fn diagnostics(samples: &[f32], channels: usize, sample_rate: u32) -> DiagnosticSummary {
    let silence_threshold = 10.0_f64.powf(-60.0 / 20.0);
    let minimum_silence = (sample_rate / 10) as usize;
    let frames = samples.len() / channels;
    let frame_peaks: Vec<f64> = samples[..frames * channels]
        .chunks_exact(channels)
        .map(|frame| {
            frame
                .iter()
                .map(|sample| f64::from(*sample).abs())
                .fold(0.0, f64::max)
        })
        .collect();
    let mut clipping = Vec::new();
    for channel in 0..channels {
        let channel_samples: Vec<f64> = samples[..frames * channels]
            .iter()
            .skip(channel)
            .step_by(channels)
            .map(|sample| f64::from(*sample))
            .collect();
        clipping.extend(runs(
            &channel_samples,
            |sample| sample.abs() >= 0.999_969,
            3,
        ));
    }
    DiagnosticSummary {
        silence: runs(
            &frame_peaks,
            |peak| peak <= silence_threshold,
            minimum_silence,
        ),
        clipping: merge_ranges(clipping),
    }
}

/// Sorts ranges and merges overlapping or touching ones.
fn merge_ranges(mut ranges: Vec<FrameRange>) -> Vec<FrameRange> {
    ranges.sort_by_key(|range| (range.start_frame, range.end_frame));
    let mut merged: Vec<FrameRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start_frame <= last.end_frame => {
                last.end_frame = last.end_frame.max(range.end_frame);
            }
            _ => merged.push(range),
        }
    }
    merged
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

    #[global_allocator]
    static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    #[test]
    fn delay_impulse_time_and_feedback_are_sample_accurate() {
        let delay = StereoDelay::new(48_000);
        assert!(delay.set_parameter("time_ms", 10.0));
        assert!(delay.set_parameter("mix", 1.0));
        assert!(delay.set_parameter("feedback", 0.5));
        assert!(delay.set_parameter("ping_pong", 0.0));
        assert!(delay.set_parameter("damping_hz", 20_000.0));
        let mut response = Vec::with_capacity(1_100);
        for frame in 0..1_100 {
            let mut left = if frame == 0 { 1.0 } else { 0.0 };
            let mut right = 0.0;
            delay.process_frame(&mut left, &mut right);
            response.push(left);
        }
        assert!(response[..480].iter().all(|sample| *sample == 0.0));
        assert!((response[480] - 1.0).abs() <= 1.0e-6);
        assert!((0.40..0.51).contains(&response[960]), "{}", response[960]);
    }

    #[test]
    fn tempo_synced_delay_tracks_tempo_changes() {
        let delay = StereoDelay::new(48_000);
        assert!(delay.set_parameter("sync", 1.0));
        assert!(delay.set_parameter("division", 7.0));
        assert!(delay.set_parameter("mix", 1.0));
        assert!(delay.set_parameter("feedback", 0.0));
        delay.set_tempo(120.0);
        let mut first_at = None;
        for frame in 0..25_000 {
            let (mut left, mut right) = (if frame == 0 { 1.0 } else { 0.0 }, 0.0);
            delay.process_frame(&mut left, &mut right);
            if left != 0.0 && first_at.is_none() {
                first_at = Some(frame);
            }
        }
        assert_eq!(first_at, Some(24_000));
        delay.reset();
        delay.set_tempo(240.0);
        first_at = None;
        for frame in 0..13_000 {
            let (mut left, mut right) = (if frame == 0 { 1.0 } else { 0.0 }, 0.0);
            delay.process_frame(&mut left, &mut right);
            if left != 0.0 && first_at.is_none() {
                first_at = Some(frame);
            }
        }
        assert_eq!(first_at, Some(12_000));
    }

    #[test]
    fn wet_dry_parameter_changes_are_smoothed() {
        let delay = StereoDelay::new(48_000);
        assert!(delay.set_parameter("mix", 0.0));
        let (mut left, mut right) = (1.0, 1.0);
        delay.process_frame(&mut left, &mut right);
        assert_eq!(left, 1.0);
        assert!(delay.set_parameter("mix", 1.0));
        left = 1.0;
        right = 1.0;
        delay.process_frame(&mut left, &mut right);
        assert!(left > 0.99, "first smoothed sample={left}");
    }

    #[test]
    fn reverb_decay_and_dry_mix_are_well_behaved() {
        let mut dry = Reverb::new(48_000);
        assert!(dry.set_parameter("mix", 0.0));
        let mut samples = [0.25, -0.5, 0.0, 0.0];
        dry.process_stereo(&mut samples);
        assert_eq!(samples, [0.25, -0.5, 0.0, 0.0]);

        let reverb = Reverb::new(48_000);
        assert!(reverb.set_parameter("mix", 1.0));
        assert!(reverb.set_parameter("predelay_ms", 0.0));
        let mut early = 0.0_f64;
        let mut late = 0.0_f64;
        for frame in 0..240_000 {
            let mut left = if frame == 0 { 1.0 } else { 0.0 };
            let mut right = left;
            reverb.process_frame(&mut left, &mut right);
            let energy = f64::from(left * left + right * right);
            if (24_000..72_000).contains(&frame) {
                early += energy;
            }
            if (192_000..240_000).contains(&frame) {
                late += energy;
            }
        }
        assert!(early > 0.0 && late < early, "early={early} late={late}");
    }

    #[test]
    fn reverb_width_change_is_dezippered_inside_the_dsp() {
        let control = Reverb::new(48_000);
        let changed = Reverb::new(48_000);
        for reverb in [&control, &changed] {
            assert!(reverb.set_parameter("mix", 1.0));
            assert!(reverb.set_parameter("predelay_ms", 0.0));
        }
        for frame in 0..8_000 {
            let mut control_left = if frame == 0 { 1.0 } else { 0.0 };
            let mut control_right = 0.0;
            let mut changed_left = control_left;
            let mut changed_right = control_right;
            control.process_frame(&mut control_left, &mut control_right);
            changed.process_frame(&mut changed_left, &mut changed_right);
        }

        assert!(changed.set_parameter("width", 0.0));
        let mut first_delta = 0.0_f32;
        let mut maximum_delta = 0.0_f32;
        for frame in 0..4_000 {
            let (mut control_left, mut control_right) = (0.0, 0.0);
            let (mut changed_left, mut changed_right) = (0.0, 0.0);
            control.process_frame(&mut control_left, &mut control_right);
            changed.process_frame(&mut changed_left, &mut changed_right);
            let delta = (changed_left - control_left)
                .abs()
                .max((changed_right - control_right).abs());
            if frame == 0 {
                first_delta = delta;
            }
            maximum_delta = maximum_delta.max(delta);
        }
        assert!(
            maximum_delta > 0.0,
            "width must eventually change the wet field"
        );
        assert!(
            first_delta < maximum_delta * 0.05,
            "first delta {first_delta} should be much smaller than settled delta {maximum_delta}"
        );
    }

    #[test]
    fn limiter_respects_ceiling_and_reports_lookahead() {
        let limiter = Limiter::new(48_000);
        assert!(limiter.set_parameter("ceiling_db", -6.0));
        assert!(limiter.set_parameter("lookahead_ms", 2.0));
        assert_eq!(limiter.latency_samples(), 96);
        let ceiling = db_to_linear(-6.0);
        let mut peak = 0.0_f32;
        for frame in 0..2_000 {
            let burst = if frame < 500 {
                (std::f32::consts::TAU * 997.0 * frame as f32 / 48_000.0).sin() * 2.0
            } else {
                0.0
            };
            let (mut left, mut right) = (burst, -burst);
            limiter.process_frame(&mut left, &mut right);
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak <= ceiling + 1.0e-6, "peak={peak} ceiling={ceiling}");
    }

    #[test]
    fn saturator_is_transparent_at_zero_and_adds_harmonics_with_drive() {
        let transparent = Saturator::new(48_000);
        for frame in 0..1_000 {
            let input = (std::f32::consts::TAU * 1_000.0 * frame as f32 / 48_000.0).sin() * 0.3;
            let (mut left, mut right) = (input, input);
            transparent.process_frame(&mut left, &mut right);
            assert!((left - input).abs() <= 1.0e-7);
        }
        let harmonic_energy = |drive_db| {
            let saturator = Saturator::new(48_000);
            assert!(saturator.set_parameter("drive_db", drive_db));
            let mut harmonics = [0.0_f64; 4];
            for frame in 0..4_800 {
                let input = (std::f32::consts::TAU * 1_000.0 * frame as f32 / 48_000.0).sin() * 0.5;
                let (mut left, mut right) = (input, input);
                saturator.process_frame(&mut left, &mut right);
                for harmonic in 1..=4 {
                    let phase =
                        std::f64::consts::TAU * 1_000.0 * harmonic as f64 * frame as f64 / 48_000.0;
                    harmonics[harmonic - 1] += f64::from(left) * phase.sin();
                }
            }
            harmonics[1..]
                .iter()
                .map(|value| value * value)
                .sum::<f64>()
                / (harmonics[0] * harmonics[0]).max(1.0e-20)
        };
        assert!(harmonic_energy(24.0) > harmonic_energy(3.0));
    }

    #[test]
    fn gate_threshold_and_time_constants_control_gain() {
        let gate = NoiseGate::new(48_000);
        assert!(gate.set_parameter("threshold_db", -30.0));
        assert!(gate.set_parameter("attack_ms", 1.0));
        assert!(gate.set_parameter("hold_ms", 0.0));
        assert!(gate.set_parameter("release_ms", 20.0));
        let mut left = 0.001;
        let mut right;
        for _ in 0..2_000 {
            left = 0.001;
            right = 0.001;
            gate.process_frame(&mut left, &mut right);
        }
        assert!(left.abs() < 1.0e-4);
        let mut attack_start = 0.0;
        for frame in 0..500 {
            left = 0.5;
            right = 0.5;
            gate.process_frame(&mut left, &mut right);
            if frame == 0 {
                attack_start = left;
            }
        }
        assert!(left > 0.45 && attack_start < left);
        left = 0.0;
        right = 0.0;
        gate.process_frame(&mut left, &mut right);
        let gain_after_one_release_sample = f32::from_bits(gate.gain.load(Ordering::Relaxed));
        assert!((0.9..1.0).contains(&gain_after_one_release_sample));
    }

    #[test]
    fn all_builtin_effect_process_paths_allocate_nothing_and_stay_finite() {
        let delay = StereoDelay::new(48_000);
        let reverb = Reverb::new(48_000);
        let limiter = Limiter::new(48_000);
        let saturator = Saturator::new(48_000);
        let chorus = Chorus::new(48_000);
        let gate = NoiseGate::new(48_000);
        let mut outputs = [[0.25_f32, -0.25_f32]; 6];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..4_096 {
                let [left, right] = &mut outputs[0];
                delay.process_frame(left, right);
                let [left, right] = &mut outputs[1];
                reverb.process_frame(left, right);
                let [left, right] = &mut outputs[2];
                limiter.process_frame(left, right);
                let [left, right] = &mut outputs[3];
                saturator.process_frame(left, right);
                let [left, right] = &mut outputs[4];
                chorus.process_frame(left, right);
                let [left, right] = &mut outputs[5];
                gate.process_frame(left, right);
            }
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(outputs.into_iter().flatten().all(
            |sample| sample.is_finite() && (sample == 0.0 || sample.abs() >= f32::MIN_POSITIVE)
        ));
    }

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

    fn synth_positive_crossing_frequency(synth: &PolySynth, frames: usize, skip: usize) -> f64 {
        let mut previous = 0.0_f32;
        let mut crossings = 0_usize;
        for frame in 0..frames {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
            if frame >= skip && previous <= 0.0 && left > 0.0 {
                crossings += 1;
            }
            previous = left;
        }
        crossings as f64 * 48_000.0 / (frames - skip) as f64
    }

    #[test]
    fn synth_pitch_bend_changes_rendered_frequency_by_two_semitones() {
        let center = PolySynth::new(48_000);
        let bent = PolySynth::new(48_000);
        for synth in [&center, &bent] {
            assert!(synth.set_parameter("waveform", 0.0));
            assert!(synth.set_parameter("attack_ms", 0.1));
            assert!(synth.set_parameter("filter_cutoff_hz", 4_000.0));
            assert!(synth.set_parameter("filter_env_amount", 0.0));
            synth.note_on(69, 127);
        }
        bent.pitch_bend(16_383);
        let center_hz = synth_positive_crossing_frequency(&center, 48_000, 4_800);
        let bent_hz = synth_positive_crossing_frequency(&bent, 48_000, 4_800);
        let expected_ratio = 2.0_f64.powf(2.0 / 12.0);
        assert!((center_hz - 440.0).abs() < 1.0, "center={center_hz}");
        assert!(
            (bent_hz / center_hz - expected_ratio).abs() < 0.005,
            "center={center_hz}, bent={bent_hz}"
        );
    }

    #[test]
    fn synth_cc64_holds_released_voice_until_pedal_is_lifted() {
        let synth = PolySynth::new(48_000);
        assert!(synth.set_parameter("attack_ms", 0.1));
        assert!(synth.set_parameter("release_ms", 1.0));
        synth.note_on(60, 100);
        synth.control_change(64, 127);
        synth.note_off(60);
        for _ in 0..5_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 1);
        synth.control_change(64, 0);
        for _ in 0..5_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn synth_cc1_changes_filter_response() {
        let closed = PolySynth::new(48_000);
        let open = PolySynth::new(48_000);
        for synth in [&closed, &open] {
            assert!(synth.set_parameter("filter_cutoff_hz", 300.0));
            assert!(synth.set_parameter("filter_env_amount", 0.0));
            synth.note_on(69, 127);
        }
        open.control_change(1, 127);
        let mut difference = 0.0_f32;
        for _ in 0..4_096 {
            let (mut closed_left, mut closed_right) = (0.0, 0.0);
            let (mut open_left, mut open_right) = (0.0, 0.0);
            closed.process_frame(&mut closed_left, &mut closed_right);
            open.process_frame(&mut open_left, &mut open_right);
            difference += (closed_left - open_left).abs();
        }
        assert!(difference > 0.1);
    }

    #[test]
    fn synth_default_parameters_stay_bounded_and_finite_at_common_sample_rates() {
        // Regression: the Chamberlin SVF diverged at the documented 8 kHz default cutoff
        // (f = 2·sin(π·8000/48000) = 1.0), which turned the whole master mix into NaN.
        for sample_rate in [44_100, 48_000, 96_000] {
            let synth = PolySynth::new(sample_rate);
            for note in [36, 60, 72, 96] {
                synth.note_on(note, 127);
            }
            let mut peak = 0.0_f32;
            for frame in 0..sample_rate as usize {
                if frame == sample_rate as usize / 2 {
                    for note in [36, 60, 72, 96] {
                        synth.note_off(note);
                    }
                }
                let (mut left, mut right) = (0.0, 0.0);
                synth.process_frame(&mut left, &mut right);
                assert!(
                    left.is_finite() && right.is_finite(),
                    "non-finite at {sample_rate} Hz frame {frame}"
                );
                peak = peak.max(left.abs());
            }
            assert!(
                peak > 0.01,
                "synth must be audible at {sample_rate} Hz (peak {peak})"
            );
            // Four saw voices at velocity 127 legitimately approach full scale; the
            // failure mode being guarded is divergence (tens/thousands or NaN).
            assert!(
                peak <= 2.0,
                "synth diverged at {sample_rate} Hz (peak {peak})"
            );
        }
    }

    #[test]
    fn synth_filter_is_stable_across_full_cutoff_and_resonance_range() {
        let synth = PolySynth::new(48_000);
        for cutoff in [20.0, 1_000.0, 8_000.0, 12_000.0, 20_000.0] {
            for resonance in [0.0, 0.5, 1.0] {
                assert!(synth.set_parameter("filter_cutoff_hz", cutoff));
                assert!(synth.set_parameter("filter_resonance", resonance));
                assert!(synth.set_parameter("filter_env_amount", 1.0));
                synth.reset();
                synth.note_on(60, 127);
                for _ in 0..8_192 {
                    let (mut left, mut right) = (0.0, 0.0);
                    synth.process_frame(&mut left, &mut right);
                    assert!(
                        left.is_finite() && left.abs() <= 4.0,
                        "cutoff {cutoff} res {resonance} -> {left}"
                    );
                }
            }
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

    #[test]
    fn fresh_limiter_reports_no_gain_reduction_while_its_lookahead_fills() {
        let limiter = Limiter::new(48_000);
        for _ in 0..16 {
            let (mut left, mut right) = (0.0, 0.0);
            limiter.process_frame(&mut left, &mut right);
        }
        assert_eq!(limiter.take_gain_reduction(), 1.0);
    }

    #[test]
    fn instruments_and_filters_survive_very_low_sample_rates() {
        for sample_rate in [1, 8, 32, 40] {
            let synth = PolySynth::new(sample_rate);
            synth.note_on(60, 100);
            let drums = DrumSynth::new(sample_rate);
            for pad in 0..DRUM_PAD_COUNT {
                drums.note_on(drum_pad_note(pad).unwrap(), 127);
            }
            let sample = PadSample::new(std::sync::Arc::from(vec![0.5_f32; 64]), 1, 48_000)
                .expect("valid sample");
            let sampler =
                Sampler::with_samples(sample_rate, std::array::from_fn(|_| Some(sample.clone())));
            assert!(sampler.set_parameter("filter_cutoff_hz", 1_000.0));
            sampler.note_on(60, 100);
            for _ in 0..64 {
                let (mut left, mut right) = (0.0, 0.0);
                synth.process_frame(&mut left, &mut right);
                drums.process_frame(&mut left, &mut right);
                sampler.process_frame(&mut left, &mut right);
                assert!(left.is_finite() && right.is_finite(), "rate={sample_rate}");
            }
        }
    }

    #[test]
    fn true_peak_detects_inter_sample_peaks_between_samples() {
        // A quarter-rate sine sampled 45 degrees off its crest never lands a
        // sample on the peak: every sample sits at 0.707 of the true amplitude.
        let sample_rate = 48_000;
        let amplitude = 0.5_f64;
        let samples: Vec<f32> = (0..sample_rate)
            .map(|index| {
                (amplitude
                    * (std::f64::consts::FRAC_PI_2 * index as f64 + std::f64::consts::FRAC_PI_4)
                        .sin()) as f32
            })
            .collect();
        let sample_peak_db = 20.0 * (amplitude * std::f64::consts::FRAC_1_SQRT_2).log10();
        let true_peak_db = 20.0 * amplitude.log10();
        let result = analyze_interleaved(&samples, 1, sample_rate, AnalysisKind::Loudness);
        let measured = result.loudness.unwrap().true_peak_dbtp;
        assert!(
            (measured - true_peak_db).abs() <= 0.2,
            "measured={measured} true={true_peak_db} sample={sample_peak_db}"
        );
    }

    #[test]
    fn true_peak_is_the_loudest_channel_not_the_downmix() {
        let sample_rate = 48_000;
        let mut hard_left = Vec::new();
        let mut anti_phase = Vec::new();
        for index in 0..sample_rate {
            let value = (0.9
                * (std::f64::consts::TAU * 997.0 * index as f64 / sample_rate as f64).sin())
                as f32;
            hard_left.extend([value, 0.0]);
            anti_phase.extend([value, -value]);
        }
        let expected = 20.0 * 0.9_f64.log10();
        for samples in [hard_left, anti_phase] {
            let result = analyze_interleaved(&samples, 2, sample_rate, AnalysisKind::Loudness);
            let measured = result.loudness.unwrap().true_peak_dbtp;
            assert!((measured - expected).abs() <= 0.1, "measured={measured}");
        }
    }

    #[test]
    fn diagnostics_inspect_every_channel_rather_than_the_downmix() {
        let sample_rate = 48_000;
        // Left clips hard while right stays silent: the downmix never reaches full scale.
        let mut clipped_left = vec![0.0_f32; 2 * 1_000];
        for frame in 500..504 {
            clipped_left[frame * 2] = 1.0;
        }
        let diagnostics =
            analyze_interleaved(&clipped_left, 2, sample_rate, AnalysisKind::Diagnostics)
                .diagnostics
                .unwrap();
        assert_eq!(
            diagnostics.clipping,
            vec![FrameRange {
                start_frame: 500,
                end_frame: 504
            }]
        );
        // Loud anti-phase content cancels in the downmix but is not silence.
        let anti_phase: Vec<f32> = (0..sample_rate)
            .flat_map(|index| {
                let value = (0.5
                    * (std::f64::consts::TAU * 440.0 * index as f64 / sample_rate as f64).sin())
                    as f32;
                [value, -value]
            })
            .collect();
        let diagnostics =
            analyze_interleaved(&anti_phase, 2, sample_rate, AnalysisKind::Diagnostics)
                .diagnostics
                .unwrap();
        assert!(diagnostics.silence.is_empty(), "{:?}", diagnostics.silence);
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
