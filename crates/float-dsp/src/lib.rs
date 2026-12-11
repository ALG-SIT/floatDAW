//! Offline DSP analysis shared by previews and future ML-worker augmentation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

mod drum_synth;
pub mod mix_features;
pub mod physical;
pub mod preamp;
mod sampler;

pub use drum_synth::{
    DRUM_DECAY_FULL_MS, DRUM_PAD_COUNT, DRUM_PARAMETERS, DrumSynth, PadSample, drum_pad_note,
    drum_pad_parameter_prefix, drum_parameter_default,
};
pub use preamp::{PREAMP_PARAMETERS, Preamp, PreampMode};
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

#[cfg(test)]
thread_local! {
    // Count completed work so tests distinguish early cancellation from a later polling phase.
    static TEST_WSOLA_GRAINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TEST_SINC_BLOCKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A non-realtime pitch/stretch transform was cancelled before returning its PCM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DspCancelled;

impl std::fmt::Display for DspCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pitch/stretch processing cancelled")
    }
}

impl std::error::Error for DspCancelled {}

fn check_dsp_cancellation(is_cancelled: &mut impl FnMut() -> bool) -> Result<(), DspCancelled> {
    if is_cancelled() {
        return Err(DspCancelled);
    }
    Ok(())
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
    wsola_stretch(input, channels, duration_factor, quality, &mut || false)
        .expect("the cancellation predicate is always false")
}

fn wsola_stretch(
    input: &[f32],
    channels: usize,
    duration_factor: f64,
    quality: WsolaQuality,
    is_cancelled: &mut impl FnMut() -> bool,
) -> Result<Vec<f32>, DspCancelled> {
    if channels == 0 || input.is_empty() || !duration_factor.is_finite() || duration_factor <= 0.0 {
        return Ok(Vec::new());
    }
    let input_frames = input.len() / channels;
    if input_frames == 0 {
        return Ok(Vec::new());
    }
    let output_frames = ((input_frames as f64 * duration_factor).round() as usize).max(1);
    if input_frames < 32 || (duration_factor - 1.0).abs() < 1.0e-9 {
        let mut output = vec![0.0; output_frames * channels];
        let copied = output.len().min(input_frames * channels);
        for (destination, source) in output[..copied]
            .chunks_mut(16_384)
            .zip(input[..copied].chunks(16_384))
        {
            check_dsp_cancellation(is_cancelled)?;
            destination.copy_from_slice(source);
        }
        return Ok(output);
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

    check_dsp_cancellation(is_cancelled)?;
    add_wsola_grain(input, channels, 0, &mut output, &mut weights, 0, window);
    let mut output_position = synthesis_hop;
    let mut expected_input = analysis_hop;
    while output_position < output_frames {
        check_dsp_cancellation(is_cancelled)?;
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
        if frame.is_multiple_of(1_024) {
            check_dsp_cancellation(is_cancelled)?;
        }
        if weight > f32::EPSILON {
            for channel in 0..channels {
                output[frame * channels + channel] /= weight;
            }
        }
    }
    Ok(output)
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
    pitch_shift_and_stretch_interleaved(input, channels, semitones, 1.0, quality)
}

/// Pitch-shifts and time-stretches interleaved audio to a requested output duration.
///
/// The source is resampled once to set pitch, then WSOLA adjusts the resampled buffer to
/// `input_frames * duration_factor` frames. All work and allocation happen outside RT.
pub fn pitch_shift_and_stretch_interleaved(
    input: &[f32],
    channels: usize,
    semitones: f64,
    duration_factor: f64,
    quality: WsolaQuality,
) -> Vec<f32> {
    pitch_shift_and_stretch_interleaved_cancellable(
        input,
        channels,
        semitones,
        duration_factor,
        quality,
        || false,
    )
    .expect("the cancellation predicate is always false")
}

/// Runs the same non-realtime transform, polling `is_cancelled` before and during processing.
///
/// Returns [`DspCancelled`] as soon as a checkpoint observes `true`, discarding any partial PCM.
/// The callback should return quickly, for example by reading an atomic flag. With an unset flag,
/// the output is identical to [`pitch_shift_and_stretch_interleaved`].
pub fn pitch_shift_and_stretch_interleaved_cancellable(
    input: &[f32],
    channels: usize,
    semitones: f64,
    duration_factor: f64,
    quality: WsolaQuality,
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<Vec<f32>, DspCancelled> {
    check_dsp_cancellation(&mut is_cancelled)?;
    if channels == 0 || input.is_empty() || !semitones.is_finite() {
        return Ok(Vec::new());
    }
    if !duration_factor.is_finite() || duration_factor <= 0.0 {
        return Ok(Vec::new());
    }
    let ratio = 2.0_f64.powf(semitones / 12.0);
    let input_frames = input.len() / channels;
    if input_frames == 0 {
        return Ok(Vec::new());
    }
    let target_frames = ((input_frames as f64 * duration_factor).round() as usize).max(1);
    let output = if semitones.abs() < 1.0e-9 {
        wsola_stretch(input, channels, duration_factor, quality, &mut is_cancelled)?
    } else {
        let pitched_frames = ((input_frames as f64 / ratio).round() as usize).max(1);
        let resampled =
            sinc_resample_interleaved(input, channels, pitched_frames, &mut is_cancelled)?;
        check_dsp_cancellation(&mut is_cancelled)?;
        let stretched = wsola_stretch(
            &resampled,
            channels,
            target_frames as f64 / pitched_frames as f64,
            quality,
            &mut is_cancelled,
        )?;
        resize_interleaved(stretched, channels, target_frames)
    };
    check_dsp_cancellation(&mut is_cancelled)?;
    Ok(output)
}

fn sinc_resample_interleaved(
    input: &[f32],
    channels: usize,
    output_frames: usize,
    is_cancelled: &mut impl FnMut() -> bool,
) -> Result<Vec<f32>, DspCancelled> {
    const HALF_TAPS: i64 = 16;
    let input_frames = input.len() / channels;
    let scale = input_frames as f64 / output_frames as f64;
    let cutoff = (1.0 / scale).min(1.0);
    let mut output = vec![0.0; output_frames.saturating_mul(channels)];
    for output_frame in 0..output_frames {
        if output_frame.is_multiple_of(128) {
            check_dsp_cancellation(is_cancelled)?;
        }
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
        #[cfg(test)]
        if (output_frame + 1).is_multiple_of(128) {
            TEST_SINC_BLOCKS.with(|blocks| blocks.set(blocks.get() + 1));
        }
    }
    Ok(output)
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
    #[cfg(test)]
    TEST_WSOLA_GRAINS.with(|grains| grains.set(grains.get() + 1));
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
const SYNTH_VOICE_RESERVED: u8 = u8::MAX - 1;
const PITCH_BEND_CENTER: u16 = 8_192;

fn pack_synth_gain(gain_db: f64) -> u64 {
    let db = gain_db as f32;
    let linear = 10.0_f64.powf(gain_db / 20.0) as f32;
    u64::from(db.to_bits()) | (u64::from(linear.to_bits()) << 32)
}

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
    scope: AtomicU8,
    stage: AtomicU8,
    phase: AtomicU64,
    frequency_hz: AtomicU64,
    level: AtomicU64,
    velocity: AtomicU64,
    last_output: AtomicU64,
    steal_tail: AtomicU64,
    steal_tail_frames: AtomicU32,
    age: AtomicU64,
    filter_low: AtomicU64,
    filter_band: AtomicU64,
    key_down: AtomicBool,
    processing: AtomicBool,
    generation: AtomicU32,
    pending_release_generation: AtomicU32,
    pending_reset_generation: AtomicU32,
}

impl SynthVoice {
    fn new() -> Self {
        Self {
            note: AtomicU8::new(SYNTH_VOICE_FREE),
            scope: AtomicU8::new(0),
            stage: AtomicU8::new(EnvelopeStage::Off as u8),
            phase: AtomicU64::new(0.0_f64.to_bits()),
            frequency_hz: AtomicU64::new(0.0_f64.to_bits()),
            level: AtomicU64::new(0.0_f64.to_bits()),
            velocity: AtomicU64::new(0.0_f64.to_bits()),
            last_output: AtomicU64::new(0.0_f64.to_bits()),
            steal_tail: AtomicU64::new(0.0_f64.to_bits()),
            steal_tail_frames: AtomicU32::new(0),
            age: AtomicU64::new(0),
            filter_low: AtomicU64::new(0.0_f64.to_bits()),
            filter_band: AtomicU64::new(0.0_f64.to_bits()),
            key_down: AtomicBool::new(false),
            processing: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            pending_release_generation: AtomicU32::new(u32::MAX),
            pending_reset_generation: AtomicU32::new(u32::MAX),
        }
    }

    fn reset(&self) {
        self.note.store(SYNTH_VOICE_FREE, Ordering::Relaxed);
        self.scope.store(0, Ordering::Relaxed);
        self.stage
            .store(EnvelopeStage::Off as u8, Ordering::Relaxed);
        self.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.frequency_hz
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.velocity.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.last_output.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.steal_tail.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.steal_tail_frames.store(0, Ordering::Relaxed);
        self.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_band.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.key_down.store(false, Ordering::Relaxed);
        self.pending_release_generation
            .store(u32::MAX, Ordering::Relaxed);
        self.pending_reset_generation
            .store(u32::MAX, Ordering::Relaxed);
    }
}

/// Allocation-free, sixteen-voice polyphonic subtractive synthesizer.
///
/// Parameters and voice history are atomic so one immutable compiled graph can
/// receive control changes while its single audio callback advances DSP state.
pub struct PolySynth {
    sample_rate: f64,
    filter_min_cutoff: f64,
    filter_max_cutoff: f64,
    filter_g_table: Box<[f64]>,
    filter_mod_table: Box<[f64]>,
    waveform: AtomicU8,
    attack_ms: AtomicU64,
    decay_ms: AtomicU64,
    sustain: AtomicU64,
    release_ms: AtomicU64,
    filter_cutoff_hz: AtomicU64,
    filter_resonance: AtomicU64,
    filter_env_amount: AtomicU64,
    velocity_sensitivity: AtomicU64,
    gain: AtomicU64,
    pitch_bend_ratio: AtomicU64,
    pitch_bend_value: AtomicU32,
    pitch_bend_range: AtomicU8,
    sustain_pedal_scopes: AtomicU32,
    mod_wheel: AtomicU8,
    channel_pressure: AtomicU8,
    next_age: AtomicU64,
    voices: [SynthVoice; SYNTH_VOICE_COUNT],
}

impl PolySynth {
    /// Creates a silent synthesizer with the documented parameter defaults.
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = f64::from(sample_rate.max(1));
        const FILTER_TABLE_SIZE: usize = 4096;
        const MOD_TABLE_SIZE: usize = 3073;
        let maximum_cutoff = (sample_rate * 0.45).clamp(0.001, 20_000.0);
        let minimum_cutoff = 20.0_f64.min(maximum_cutoff);
        let filter_g_table = (0..FILTER_TABLE_SIZE)
            .map(|index| {
                let frequency = minimum_cutoff
                    + (maximum_cutoff - minimum_cutoff) * index as f64
                        / (FILTER_TABLE_SIZE - 1) as f64;
                (std::f64::consts::PI * frequency / sample_rate).tan()
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let filter_mod_table = (0..MOD_TABLE_SIZE)
            .map(|index| 2.0_f64.powf(index as f64 / 256.0 - 5.0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            sample_rate,
            filter_min_cutoff: minimum_cutoff,
            filter_max_cutoff: maximum_cutoff,
            filter_g_table,
            filter_mod_table,
            waveform: AtomicU8::new(2),
            attack_ms: AtomicU64::new(10.0_f64.to_bits()),
            decay_ms: AtomicU64::new(180.0_f64.to_bits()),
            sustain: AtomicU64::new(0.7_f64.to_bits()),
            release_ms: AtomicU64::new(350.0_f64.to_bits()),
            filter_cutoff_hz: AtomicU64::new(8_000.0_f64.to_bits()),
            filter_resonance: AtomicU64::new(0.1_f64.to_bits()),
            filter_env_amount: AtomicU64::new(0.25_f64.to_bits()),
            velocity_sensitivity: AtomicU64::new(0.8_f64.to_bits()),
            gain: AtomicU64::new(pack_synth_gain(-12.0)),
            pitch_bend_ratio: AtomicU64::new(1.0_f64.to_bits()),
            pitch_bend_value: AtomicU32::new(u32::from(PITCH_BEND_CENTER)),
            pitch_bend_range: AtomicU8::new(2),
            sustain_pedal_scopes: AtomicU32::new(0),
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
        if id == "gain_db" {
            return self.set_gain_db(value);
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
            _ => return false,
        };
        target.store(value.to_bits(), Ordering::Release);
        true
    }

    /// Stores the display value and its render gain in one coherent atomic word.
    fn set_gain_db(&self, value: f64) -> bool {
        if !value.is_finite() || !(-60.0..=12.0).contains(&value) {
            return false;
        }
        self.gain.store(pack_synth_gain(value), Ordering::Release);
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
            "gain_db" => {
                let packed = self.gain.load(Ordering::Acquire);
                return Some(f64::from(f32::from_bits(packed as u32)));
            }
            _ => return None,
        };
        Some(f64::from_bits(value.load(Ordering::Acquire)))
    }

    /// Starts a MIDI note, stealing the oldest active voice when all voices are busy.
    pub fn note_on(&self, note: u8, velocity: u8) {
        self.note_on_scoped(note, velocity, 0);
    }

    /// Starts a note tagged with a bounded source/channel scope.
    ///
    /// Scopes `0..=15` are timeline channels and `16..=31` are live-input
    /// channels. Notes in different scopes can share a pitch and are released
    /// independently. Values above 31 are ignored.
    pub fn note_on_scoped(&self, note: u8, velocity: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        if velocity == 0 {
            self.note_off_scoped(note, scope);
            return;
        }
        let mut reservation = None;
        let mut attempted_voices = 0_u32;
        for _ in 0..self.voices.len() {
            let free = self.voices.iter().enumerate().find_map(|(index, voice)| {
                let bit = 1_u32 << index;
                if attempted_voices & bit != 0
                    || voice.note.load(Ordering::Acquire) != SYNTH_VOICE_FREE
                {
                    return None;
                }
                attempted_voices |= bit;
                voice
                    .note
                    .compare_exchange(
                        SYNTH_VOICE_FREE,
                        SYNTH_VOICE_RESERVED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                    .then_some(voice)
            });
            if let Some(voice) = free {
                if voice
                    .processing
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    reservation = Some((voice, false));
                    break;
                }
                voice.note.store(SYNTH_VOICE_FREE, Ordering::Release);
                continue;
            }
            let Some((oldest_index, oldest)) = self
                .voices
                .iter()
                .enumerate()
                .filter(|(index, voice)| {
                    attempted_voices & (1_u32 << index) == 0
                        && voice.note.load(Ordering::Acquire) != SYNTH_VOICE_FREE
                        && voice.note.load(Ordering::Acquire) != SYNTH_VOICE_RESERVED
                })
                .min_by_key(|(_, voice)| voice.age.load(Ordering::Acquire))
            else {
                break;
            };
            attempted_voices |= 1_u32 << oldest_index;
            let previous_note = oldest.note.load(Ordering::Acquire);
            if previous_note == SYNTH_VOICE_FREE || previous_note == SYNTH_VOICE_RESERVED {
                continue;
            }
            if oldest
                .note
                .compare_exchange(
                    previous_note,
                    SYNTH_VOICE_RESERVED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }
            if oldest
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                reservation = Some((oldest, true));
                break;
            }
            oldest.note.store(previous_note, Ordering::Release);
        }
        let Some((voice, stealing)) = reservation else {
            return;
        };
        if stealing {
            voice
                .steal_tail
                .store(voice.last_output.load(Ordering::Relaxed), Ordering::Relaxed);
            voice.steal_tail_frames.store(64, Ordering::Relaxed);
        } else {
            voice.steal_tail.store(0.0_f64.to_bits(), Ordering::Relaxed);
            voice.steal_tail_frames.store(0, Ordering::Relaxed);
        }
        voice
            .stage
            .store(EnvelopeStage::Attack as u8, Ordering::Release);
        voice.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice.frequency_hz.store(
            (440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)).to_bits(),
            Ordering::Relaxed,
        );
        voice.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice
            .velocity
            .store((f64::from(velocity) / 127.0).to_bits(), Ordering::Relaxed);
        voice.scope.store(scope, Ordering::Relaxed);
        voice.age.store(
            self.next_age.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        voice.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice
            .filter_band
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice.key_down.store(true, Ordering::Release);
        voice.generation.fetch_add(1, Ordering::AcqRel);
        voice.note.store(note, Ordering::Release);
        voice.processing.store(false, Ordering::Release);
    }

    /// Releases the oldest held voice matching a MIDI note number.
    pub fn note_off(&self, note: u8) {
        self.note_off_scoped(note, 0);
    }

    /// Releases the oldest held voice matching both pitch and source/channel scope.
    ///
    /// Scopes `0..=15` are timeline channels and `16..=31` are live-input
    /// channels. Values above 31 are ignored.
    pub fn note_off_scoped(&self, note: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        let voice = self
            .voices
            .iter()
            .filter(|voice| {
                voice.note.load(Ordering::Acquire) == note
                    && voice.scope.load(Ordering::Acquire) == scope
                    && voice.key_down.load(Ordering::Acquire)
                    && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                        != EnvelopeStage::Release
            })
            .min_by_key(|voice| voice.age.load(Ordering::Acquire));
        if let Some(voice) = voice {
            let generation = voice.generation.load(Ordering::Acquire);
            self.release_voice_snapshot(voice, note, scope, generation);
        }
    }

    fn release_voice_snapshot(&self, voice: &SynthVoice, note: u8, scope: u8, generation: u32) {
        if voice
            .processing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            if voice.note.load(Ordering::Acquire) == note
                && voice.scope.load(Ordering::Acquire) == scope
                && voice.generation.load(Ordering::Acquire) == generation
                && voice.key_down.load(Ordering::Acquire)
            {
                voice
                    .pending_release_generation
                    .store(generation, Ordering::Release);
            }
            return;
        }
        if voice.note.load(Ordering::Acquire) == note
            && voice.scope.load(Ordering::Acquire) == scope
            && voice.generation.load(Ordering::Acquire) == generation
            && voice.key_down.load(Ordering::Acquire)
        {
            voice.key_down.store(false, Ordering::Release);
            if !self.sustain_is_down(scope) {
                voice
                    .stage
                    .store(EnvelopeStage::Release as u8, Ordering::Release);
            }
        }
        voice.processing.store(false, Ordering::Release);
    }

    fn all_notes_off_scoped(&self, scope: u8) {
        for voice in &self.voices {
            let note = voice.note.load(Ordering::Acquire);
            if note != SYNTH_VOICE_FREE
                && note != SYNTH_VOICE_RESERVED
                && voice.scope.load(Ordering::Acquire) == scope
                && voice.key_down.load(Ordering::Acquire)
            {
                let generation = voice.generation.load(Ordering::Acquire);
                self.release_voice_snapshot(voice, note, scope, generation);
            }
        }
    }

    /// Applies one fourteen-bit MIDI pitch-bend value to every active voice.
    pub fn pitch_bend(&self, value: u16) {
        let value = value.min(16_383);
        self.pitch_bend_value
            .store(u32::from(value), Ordering::Release);
        let semitones = if value >= PITCH_BEND_CENTER {
            f64::from(value - PITCH_BEND_CENTER) / 8_191.0
        } else {
            -f64::from(PITCH_BEND_CENTER - value) / 8_192.0
        } * f64::from(self.pitch_bend_range.load(Ordering::Acquire));
        self.pitch_bend_ratio
            .store(2.0_f64.powf(semitones / 12.0).to_bits(), Ordering::Release);
    }

    /// Sets the pitch bend sensitivity in semitones.
    pub fn set_pitch_bend_range(&self, value: u8) {
        let value = value.clamp(1, 24);
        if self.pitch_bend_range.swap(value, Ordering::AcqRel) != value {
            self.pitch_bend(self.pitch_bend_value.load(Ordering::Acquire) as u16);
        }
    }

    /// Applies a supported MIDI controller and harmlessly ignores unknown controllers.
    pub fn control_change(&self, controller: u8, value: u8) {
        self.control_change_scoped(controller, value, 0);
    }

    /// Applies sustain or All Notes Off to one source/channel scope.
    pub fn control_change_scoped(&self, controller: u8, value: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        let value = value.min(127);
        match controller {
            1 => self.mod_wheel.store(value, Ordering::Release),
            64 => {
                let enabled = value >= 64;
                let mask = 1_u32 << scope;
                let previous = if enabled {
                    self.sustain_pedal_scopes.fetch_or(mask, Ordering::AcqRel)
                } else {
                    self.sustain_pedal_scopes.fetch_and(!mask, Ordering::AcqRel)
                };
                let was_enabled = previous & mask != 0;
                if was_enabled && !enabled {
                    for voice in &self.voices {
                        let note = voice.note.load(Ordering::Acquire);
                        if note == SYNTH_VOICE_FREE
                            || note == SYNTH_VOICE_RESERVED
                            || voice.scope.load(Ordering::Acquire) != scope
                            || voice.key_down.load(Ordering::Acquire)
                            || EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                                == EnvelopeStage::Release
                        {
                            continue;
                        }
                        let generation = voice.generation.load(Ordering::Acquire);
                        if voice
                            .processing
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                        {
                            if voice.note.load(Ordering::Acquire) == note
                                && voice.scope.load(Ordering::Acquire) == scope
                                && voice.generation.load(Ordering::Acquire) == generation
                                && !voice.key_down.load(Ordering::Acquire)
                                && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                                    != EnvelopeStage::Release
                            {
                                voice
                                    .pending_release_generation
                                    .store(generation, Ordering::Release);
                            }
                            continue;
                        }
                        if voice.note.load(Ordering::Acquire) == note
                            && voice.scope.load(Ordering::Acquire) == scope
                            && voice.generation.load(Ordering::Acquire) == generation
                            && !voice.key_down.load(Ordering::Acquire)
                            && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                                != EnvelopeStage::Release
                        {
                            voice
                                .stage
                                .store(EnvelopeStage::Release as u8, Ordering::Release);
                        }
                        voice.processing.store(false, Ordering::Release);
                    }
                }
            }
            123 => self.all_notes_off_scoped(scope),
            _ => {}
        }
    }

    fn sustain_is_down(&self, scope: u8) -> bool {
        self.sustain_pedal_scopes.load(Ordering::Acquire) & (1_u32 << scope.min(31)) != 0
    }

    /// Stores MIDI channel pressure for forward-compatible controller state.
    pub fn channel_pressure(&self, value: u8) {
        self.channel_pressure
            .store(value.min(127), Ordering::Release);
    }

    /// Clears every voice and filter history without changing parameters or controllers.
    pub fn reset(&self) {
        for voice in &self.voices {
            if voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                let generation = voice.generation.load(Ordering::Acquire);
                voice
                    .pending_reset_generation
                    .store(generation, Ordering::Release);
                continue;
            }
            voice.reset();
            voice.processing.store(false, Ordering::Release);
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

    /// Returns whether a held voice belongs to a live-input channel.
    pub fn has_live_notes(&self) -> bool {
        self.voices.iter().any(|voice| {
            let note = voice.note.load(Ordering::Acquire);
            if note == SYNTH_VOICE_FREE {
                return false;
            }
            if note == SYNTH_VOICE_RESERVED {
                return true;
            }
            if voice.scope.load(Ordering::Acquire) & 16 == 0 {
                return false;
            }
            if voice.key_down.load(Ordering::Acquire) {
                return true;
            }
            self.sustain_is_down(voice.scope.load(Ordering::Acquire))
                && !matches!(
                    EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire)),
                    EnvelopeStage::Release | EnvelopeStage::Off
                )
        })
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
        let gain = f64::from(f32::from_bits(
            (self.gain.load(Ordering::Acquire) >> 32) as u32,
        ));
        let waveform = self.waveform.load(Ordering::Acquire);
        let bend_ratio = f64::from_bits(self.pitch_bend_ratio.load(Ordering::Acquire));
        let mod_wheel = f64::from(self.mod_wheel.load(Ordering::Acquire)) / 127.0;
        let mut output = 0.0_f64;
        for voice in &self.voices {
            let note = voice.note.load(Ordering::Acquire);
            if note == SYNTH_VOICE_FREE || note == SYNTH_VOICE_RESERVED {
                continue;
            }
            if voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            if voice.note.load(Ordering::Acquire) != note {
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            let generation = voice.generation.load(Ordering::Acquire);
            if voice
                .pending_reset_generation
                .compare_exchange(generation, u32::MAX, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                voice.reset();
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            if voice
                .pending_release_generation
                .compare_exchange(generation, u32::MAX, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                voice.key_down.store(false, Ordering::Release);
                if !self.sustain_is_down(voice.scope.load(Ordering::Acquire)) {
                    voice
                        .stage
                        .store(EnvelopeStage::Release as u8, Ordering::Release);
                }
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
                        if sustain <= 1.0e-5 {
                            (0.0, EnvelopeStage::Off)
                        } else {
                            (sustain, EnvelopeStage::Sustain)
                        }
                    } else {
                        (level, stage)
                    }
                }
                EnvelopeStage::Sustain if sustain <= 1.0e-5 => {
                    let level = decay * previous_level;
                    if level <= 1.0e-5 {
                        (0.0, EnvelopeStage::Off)
                    } else {
                        (level, EnvelopeStage::Decay)
                    }
                }
                EnvelopeStage::Sustain
                    if !voice.key_down.load(Ordering::Acquire)
                        && !self.sustain_is_down(voice.scope.load(Ordering::Acquire)) =>
                {
                    (previous_level, EnvelopeStage::Release)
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
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            voice.level.store(level.to_bits(), Ordering::Relaxed);
            if next_stage != stage {
                voice.stage.store(next_stage as u8, Ordering::Relaxed);
            }
            let frequency = f64::from_bits(voice.frequency_hz.load(Ordering::Relaxed)) * bend_ratio;
            let phase_delta = (frequency / self.sample_rate).min(0.49);
            let phase = f64::from_bits(voice.phase.load(Ordering::Relaxed));
            let oscillator = oscillator_sample(waveform, phase, phase_delta);
            voice
                .phase
                .store((phase + phase_delta).fract().to_bits(), Ordering::Relaxed);
            let velocity = f64::from_bits(voice.velocity.load(Ordering::Relaxed));
            let velocity_gain = 1.0 - velocity_sensitivity + velocity_sensitivity * velocity;
            let modulation = (env_amount * level * 5.0 + mod_wheel * 2.0).clamp(-5.0, 7.0);
            let modulation_index = (((modulation + 5.0) * 256.0).round() as usize)
                .min(self.filter_mod_table.len() - 1);
            let voice_cutoff = (cutoff * self.filter_mod_table[modulation_index])
                .clamp(self.filter_min_cutoff, self.filter_max_cutoff);
            let filtered = process_svf(
                voice,
                oscillator,
                self.filter_g_for_cutoff(voice_cutoff),
                resonance,
            );
            let voice_output = filtered * level * velocity_gain;
            voice
                .last_output
                .store(voice_output.to_bits(), Ordering::Relaxed);
            output += voice_output;
            let tail_frames = voice.steal_tail_frames.load(Ordering::Relaxed);
            if tail_frames > 0 {
                output += f64::from_bits(voice.steal_tail.load(Ordering::Relaxed))
                    * (f64::from(tail_frames) / 64.0);
                voice
                    .steal_tail_frames
                    .store(tail_frames - 1, Ordering::Relaxed);
            }
            voice.processing.store(false, Ordering::Release);
        }
        let sample = flush_denormal(output * gain) as f32;
        *left += sample;
        *right += sample;
    }

    fn load(&self, value: &AtomicU64) -> f64 {
        f64::from_bits(value.load(Ordering::Acquire))
    }

    fn filter_g_for_cutoff(&self, cutoff: f64) -> f64 {
        let last = self.filter_g_table.len() - 1;
        let span = self.filter_max_cutoff - self.filter_min_cutoff;
        if span <= 0.0 || last == 0 {
            return self.filter_g_table[0];
        }
        let position =
            ((cutoff - self.filter_min_cutoff) / span * last as f64).clamp(0.0, last as f64);
        let lower = position.floor() as usize;
        let upper = (lower + 1).min(last);
        let fraction = position - lower as f64;
        self.filter_g_table[lower]
            + (self.filter_g_table[upper] - self.filter_g_table[lower]) * fraction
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

fn process_svf(voice: &SynthVoice, input: f64, g: f64, resonance: f64) -> f64 {
    // Trapezoidal-integrated (TPT) state-variable low-pass after Simper (2013).
    // Unlike the Chamberlin form this is unconditionally stable for every
    // cutoff below Nyquist, so the documented 8 kHz default and the envelope
    // modulated cutoff cannot blow up at 44.1/48 kHz.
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

fn flush_denormal(value: f64) -> f64 {
    if value.abs() < 1.0e-20 { 0.0 } else { value }
}

/// Normalized RBJ biquad coefficients shared by realtime and offline DSP.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiquadCoefficients {
    /// Feed-forward coefficient for the current input.
    pub b0: f64,
    /// Feed-forward coefficient for the previous input.
    pub b1: f64,
    /// Feed-forward coefficient for the input two samples ago.
    pub b2: f64,
    /// Feedback coefficient for the previous output.
    pub a1: f64,
    /// Feedback coefficient for the output two samples ago.
    pub a2: f64,
}

impl BiquadCoefficients {
    /// Creates a RBJ peaking-EQ filter with the requested center and bandwidth.
    pub fn peaking(sample_rate: f64, frequency_hz: f64, q: f64, gain_db: f64) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let frequency_hz = frequency_hz.clamp(0.001, sample_rate * 0.45);
        let w = 2.0 * std::f64::consts::PI * frequency_hz / sample_rate;
        let alpha = w.sin() / (2.0 * q.max(0.001));
        let amplitude = 10.0_f64.powf(gain_db / 40.0);
        Self::normalized(
            1.0 + alpha * amplitude,
            -2.0 * w.cos(),
            1.0 - alpha * amplitude,
            1.0 + alpha / amplitude,
            -2.0 * w.cos(),
            1.0 - alpha / amplitude,
        )
    }

    /// Creates a RBJ low-shelf filter with a gentle shelf slope.
    pub fn low_shelf(sample_rate: f64, frequency_hz: f64, gain_db: f64) -> Self {
        Self::shelf(sample_rate, frequency_hz, gain_db, true)
    }

    /// Creates a RBJ high-shelf filter with a gentle shelf slope.
    pub fn high_shelf(sample_rate: f64, frequency_hz: f64, gain_db: f64) -> Self {
        Self::shelf(sample_rate, frequency_hz, gain_db, false)
    }

    fn shelf(sample_rate: f64, frequency_hz: f64, gain_db: f64, low: bool) -> Self {
        let sample_rate = sample_rate.max(1.0);
        let frequency_hz = frequency_hz.clamp(0.001, sample_rate * 0.45);
        let w = 2.0 * std::f64::consts::PI * frequency_hz / sample_rate;
        let cosine = w.cos();
        let sine = w.sin();
        let amplitude = 10.0_f64.powf(gain_db / 40.0);
        let alpha = sine * 0.5 * std::f64::consts::SQRT_2;
        let beta = 2.0 * amplitude.sqrt() * alpha;
        let (b0, b1, b2, a0, a1, a2) = if low {
            (
                amplitude * ((amplitude + 1.0) - (amplitude - 1.0) * cosine + beta),
                2.0 * amplitude * ((amplitude - 1.0) - (amplitude + 1.0) * cosine),
                amplitude * ((amplitude + 1.0) - (amplitude - 1.0) * cosine - beta),
                (amplitude + 1.0) + (amplitude - 1.0) * cosine + beta,
                -2.0 * ((amplitude - 1.0) + (amplitude + 1.0) * cosine),
                (amplitude + 1.0) + (amplitude - 1.0) * cosine - beta,
            )
        } else {
            (
                amplitude * ((amplitude + 1.0) + (amplitude - 1.0) * cosine + beta),
                -2.0 * amplitude * ((amplitude - 1.0) + (amplitude + 1.0) * cosine),
                amplitude * ((amplitude + 1.0) + (amplitude - 1.0) * cosine - beta),
                (amplitude + 1.0) - (amplitude - 1.0) * cosine + beta,
                2.0 * ((amplitude - 1.0) - (amplitude + 1.0) * cosine),
                (amplitude + 1.0) - (amplitude - 1.0) * cosine - beta,
            )
        };
        Self::normalized(b0, b1, b2, a0, a1, a2)
    }

    fn normalized(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadState {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl BiquadState {
    fn process(&mut self, coefficients: BiquadCoefficients, input: f32) -> f32 {
        let input = f64::from(input);
        let output =
            coefficients.b0 * input + coefficients.b1 * self.x1 + coefficients.b2 * self.x2
                - coefficients.a1 * self.y1
                - coefficients.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = input;
        self.y2 = self.y1;
        self.y1 = flush_denormal(output);
        self.y1 as f32
    }
}

/// Three-band stereo equalizer shared by BuiltIn and CLAP wrappers.
pub struct ThreeBandEq {
    sample_rate: f64,
    low_gain_db: f64,
    mid_gain_db: f64,
    mid_frequency_hz: f64,
    high_gain_db: f64,
    coefficients: [BiquadCoefficients; 3],
    state: [[BiquadState; 2]; 3],
    #[cfg(test)]
    coefficient_recomputes: [u64; 3],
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
            coefficients: [
                BiquadCoefficients::low_shelf(48_000.0, 180.0, 0.0),
                BiquadCoefficients::peaking(48_000.0, 1_000.0, 1.0, 0.0),
                BiquadCoefficients::high_shelf(48_000.0, 8_000.0, 0.0),
            ],
            state: [[BiquadState::default(); 2]; 3],
            #[cfg(test)]
            coefficient_recomputes: [0; 3],
        };
        for section in 0..3 {
            value.update_section(section);
        }
        value
    }

    fn update_section(&mut self, section: usize) {
        self.coefficients[section] = match section {
            0 => BiquadCoefficients::low_shelf(self.sample_rate, 180.0, self.low_gain_db),
            1 => BiquadCoefficients::peaking(
                self.sample_rate,
                self.mid_frequency_hz,
                1.0,
                self.mid_gain_db,
            ),
            _ => BiquadCoefficients::high_shelf(
                self.sample_rate,
                8_000.0_f64.min(self.sample_rate * 0.45),
                self.high_gain_db,
            ),
        };
        #[cfg(test)]
        {
            self.coefficient_recomputes[section] += 1;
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
        let section = match id {
            "low_gain_db" if (-18.0..=18.0).contains(&value) => {
                if self.low_gain_db == value {
                    return true;
                }
                self.low_gain_db = value;
                0
            }
            "mid_gain_db" if (-18.0..=18.0).contains(&value) => {
                if self.mid_gain_db == value {
                    return true;
                }
                self.mid_gain_db = value;
                1
            }
            "mid_frequency_hz" if (120.0..=8_000.0).contains(&value) => {
                if self.mid_frequency_hz == value {
                    return true;
                }
                self.mid_frequency_hz = value;
                1
            }
            "high_gain_db" if (-18.0..=18.0).contains(&value) => {
                if self.high_gain_db == value {
                    return true;
                }
                self.high_gain_db = value;
                2
            }
            _ => return false,
        };
        self.update_section(section);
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
        for frame in samples.as_chunks_mut::<2>().0 {
            for (channel, sample) in frame.iter_mut().enumerate() {
                *sample = self.state[0][channel].process(self.coefficients[0], *sample);
                *sample = self.state[1][channel].process(self.coefficients[1], *sample);
                *sample = self.state[2][channel].process(self.coefficients[2], *sample);
            }
        }
    }

    fn reset(&mut self) {
        self.state = [[BiquadState::default(); 2]; 3];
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

/// Taps per phase of the true-peak interpolator (the detector's group delay is half).
const TRUE_PEAK_TAPS: usize = 16;
/// Oversampling factor of the true-peak detector, as in ITU-R BS.1770.
const TRUE_PEAK_OVERSAMPLE: usize = 4;

/// RT-safe stereo lookahead true-peak limiter.
///
/// The detector estimates inter-sample peaks with a four-times windowed-sinc
/// interpolator, so the ceiling holds after digital-to-analogue reconstruction
/// rather than only at the sample points. Gain reduction is planned across the
/// lookahead window: a trailing minimum of the required gain is averaged over
/// the same window, which guarantees the gain at a peak is no higher than the
/// peak needs while turning the reduction into a smooth ramp instead of a step.
pub struct Limiter {
    sample_rate: u32,
    ceiling_db: AtomicFloat,
    release_ms: AtomicFloat,
    lookahead_ms: AtomicFloat,
    /// Delayed program audio per channel.
    audio: [Box<[AtomicU32]>; 2],
    /// Interpolator input history per channel.
    history: [Box<[AtomicU32]>; 2],
    /// Fractional-phase interpolation coefficients, `(OVERSAMPLE - 1) * TAPS`.
    coefficients: Box<[f32]>,
    /// Required-gain values feeding the trailing minimum, indexed by sample count.
    deque_value: Box<[AtomicU32]>,
    deque_index: Box<[AtomicU64]>,
    deque_head: AtomicUsize,
    deque_len: AtomicUsize,
    /// Held minimums feeding the moving average.
    held: Box<[AtomicU32]>,
    held_sum: AtomicFloat,
    window: AtomicUsize,
    counter: AtomicU64,
    position: AtomicUsize,
    smoothed_gain: AtomicU32,
    minimum_reduction_gain: AtomicU32,
}

impl Limiter {
    /// Creates a limiter with storage for ten milliseconds of lookahead.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1);
        let length = ((f64::from(rate) * 0.01).ceil() as usize).saturating_add(2);
        let mut coefficients = Vec::with_capacity((TRUE_PEAK_OVERSAMPLE - 1) * TRUE_PEAK_TAPS);
        let center = (TRUE_PEAK_TAPS / 2 - 1) as f64;
        for phase in 1..TRUE_PEAK_OVERSAMPLE {
            let at = center + phase as f64 / TRUE_PEAK_OVERSAMPLE as f64;
            let row: Vec<f64> = (0..TRUE_PEAK_TAPS)
                .map(|tap| {
                    let x = at - tap as f64;
                    let sinc = if x.abs() < 1.0e-12 {
                        1.0
                    } else {
                        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
                    };
                    // Blackman window over the interpolator span.
                    let w = 0.5 + 0.5 * x / (TRUE_PEAK_TAPS as f64 / 2.0);
                    let w = w.clamp(0.0, 1.0);
                    let window = 0.42 - 0.5 * (std::f64::consts::TAU * w).cos()
                        + 0.08 * (2.0 * std::f64::consts::TAU * w).cos();
                    sinc * window
                })
                .collect();
            let sum: f64 = row.iter().sum();
            coefficients.extend(row.iter().map(|value| (value / sum) as f32));
        }
        Self {
            sample_rate: rate,
            ceiling_db: AtomicFloat::new(-1.0),
            release_ms: AtomicFloat::new(100.0),
            lookahead_ms: AtomicFloat::new(5.0),
            audio: [atomic_sample_buffer(length), atomic_sample_buffer(length)],
            history: [
                atomic_sample_buffer(TRUE_PEAK_TAPS),
                atomic_sample_buffer(TRUE_PEAK_TAPS),
            ],
            coefficients: coefficients.into_boxed_slice(),
            deque_value: atomic_sample_buffer(length),
            deque_index: (0..length).map(|_| AtomicU64::new(0)).collect(),
            deque_head: AtomicUsize::new(0),
            deque_len: AtomicUsize::new(0),
            held: (0..length)
                .map(|_| AtomicU32::new(1.0_f32.to_bits()))
                .collect(),
            held_sum: AtomicFloat::new(0.0),
            window: AtomicUsize::new(0),
            counter: AtomicU64::new(0),
            position: AtomicUsize::new(0),
            smoothed_gain: AtomicU32::new(1.0_f32.to_bits()),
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

    /// Estimated true peak of the stereo pair at the interpolator's center sample.
    fn true_peak(&self, input: [f32; 2], slot: usize) -> f32 {
        let taps = TRUE_PEAK_TAPS;
        let mut peak = 0.0_f32;
        for (channel, sample) in input.into_iter().enumerate() {
            let history = &self.history[channel];
            history[slot].store(sample.to_bits(), Ordering::Relaxed);
            // Oldest sample sits just after the newest in the ring.
            let read = |tap: usize| {
                let index = slot + 1 + tap;
                let index = if index >= taps { index - taps } else { index };
                f32::from_bits(history[index].load(Ordering::Relaxed))
            };
            peak = peak.max(read(taps / 2 - 1).abs());
            for phase in 0..TRUE_PEAK_OVERSAMPLE - 1 {
                let row = &self.coefficients[phase * taps..(phase + 1) * taps];
                let value: f32 = row.iter().enumerate().map(|(tap, c)| c * read(tap)).sum();
                peak = peak.max(value.abs());
            }
        }
        peak
    }

    /// Clears gain planning when the lookahead window changes length.
    fn restart_planning(&self, window: usize) {
        self.window.store(window, Ordering::Relaxed);
        self.deque_head.store(0, Ordering::Relaxed);
        self.deque_len.store(0, Ordering::Relaxed);
        for held in self.held.iter() {
            held.store(1.0_f32.to_bits(), Ordering::Relaxed);
        }
        self.held_sum.store(window as f64);
    }

    /// Processes one stereo frame without allocation or locking.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let length = self.audio[0].len();
        let position = self.position.load(Ordering::Relaxed);
        let delay = (self.latency_samples() as usize).clamp(TRUE_PEAK_TAPS / 2 + 1, length - 1);
        // Detector delay plus the trailing-minimum span equals the audio delay.
        let window = delay + 1 - TRUE_PEAK_TAPS / 2;
        if window != self.window.load(Ordering::Relaxed) {
            self.restart_planning(window);
        }
        let input = [*left, *right];
        let ceiling = db_to_linear(self.ceiling_db.load());
        let counter = self.counter.load(Ordering::Relaxed);
        let peak = self.true_peak(input, (counter % TRUE_PEAK_TAPS as u64) as usize);
        let required = if peak > ceiling { ceiling / peak } else { 1.0 };

        // Trailing minimum of the last `window` required gains (monotonic deque).
        let capacity = self.deque_value.len();
        let mut head = self.deque_head.load(Ordering::Relaxed);
        let mut len = self.deque_len.load(Ordering::Relaxed);
        while len > 0 {
            let back = (head + len - 1) % capacity;
            if f32::from_bits(self.deque_value[back].load(Ordering::Relaxed)) >= required {
                len -= 1;
            } else {
                break;
            }
        }
        let tail = (head + len) % capacity;
        self.deque_value[tail].store(required.to_bits(), Ordering::Relaxed);
        self.deque_index[tail].store(counter, Ordering::Relaxed);
        len += 1;
        while len > 0 && self.deque_index[head].load(Ordering::Relaxed) + (window as u64) <= counter
        {
            head = (head + 1) % capacity;
            len -= 1;
        }
        self.deque_head.store(head, Ordering::Relaxed);
        self.deque_len.store(len, Ordering::Relaxed);
        let held = f32::from_bits(self.deque_value[head].load(Ordering::Relaxed));

        // Moving average of the held minimum over the same window.
        let held_slot = (counter % window as u64) as usize;
        let leaving = f32::from_bits(self.held[held_slot].load(Ordering::Relaxed));
        self.held[held_slot].store(held.to_bits(), Ordering::Relaxed);
        let sum = self.held_sum.load() + f64::from(held) - f64::from(leaving);
        self.held_sum.store(sum);
        let planned = ((sum / window as f64) as f32).clamp(0.0, 1.0);

        let prior_gain = f32::from_bits(self.smoothed_gain.load(Ordering::Relaxed));
        let release = time_coefficient(f64::from(self.sample_rate), self.release_ms.load()) as f32;
        let gain = if planned < prior_gain {
            planned
        } else {
            planned + release * (prior_gain - planned)
        };
        self.smoothed_gain.store(gain.to_bits(), Ordering::Relaxed);
        atomic_min_f32(&self.minimum_reduction_gain, gain);

        let read = subtract_wrapped(position, delay, length);
        for (channel, sample) in input.into_iter().enumerate() {
            self.audio[channel][position].store(sample.to_bits(), Ordering::Relaxed);
        }
        let out = |channel: usize| {
            flush_denormal_f32(
                (f32::from_bits(self.audio[channel][read].load(Ordering::Relaxed)) * gain)
                    .clamp(-ceiling, ceiling),
            )
        };
        *left = out(0);
        *right = out(1);
        self.counter.store(counter + 1, Ordering::Relaxed);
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
        for buffer in self.audio.iter().chain(self.history.iter()) {
            for sample in buffer.iter() {
                sample.store(0, Ordering::Relaxed);
            }
        }
        self.position.store(0, Ordering::Relaxed);
        self.counter.store(0, Ordering::Relaxed);
        self.restart_planning(self.window.load(Ordering::Relaxed));
        self.smoothed_gain
            .store(1.0_f32.to_bits(), Ordering::Relaxed);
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
    previous_dry_oversampled: [AtomicU32; 2],
    previous_wet: [AtomicU32; 2],
    current_drive_db: AtomicFloat,
    current_trim_db: AtomicFloat,
    current_mix: AtomicFloat,
    current_topology: AtomicFloat,
    topology_smoothing: f64,
    started: AtomicBool,
}

impl Saturator {
    /// Creates a transparent saturator.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            drive_db: AtomicFloat::new(0.0),
            output_trim_db: AtomicFloat::new(0.0),
            mix: AtomicFloat::new(1.0),
            previous_input: std::array::from_fn(|_| AtomicU32::new(0)),
            previous_dry_oversampled: std::array::from_fn(|_| AtomicU32::new(0)),
            previous_wet: std::array::from_fn(|_| AtomicU32::new(0)),
            current_drive_db: AtomicFloat::new(0.0),
            current_trim_db: AtomicFloat::new(0.0),
            current_mix: AtomicFloat::new(1.0),
            current_topology: AtomicFloat::new(0.0),
            topology_smoothing: 1.0 - (-1.0 / (f64::from(sample_rate.max(1)) * 0.025)).exp(),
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
                "drive_db" => {
                    self.current_drive_db.store(value);
                    self.current_topology.store(Self::topology_target(value));
                }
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
        let amount = (drive_db / 36.0).clamp(0.0, 1.0) as f32;
        // Only crossfade the zero-drive transition; preserve the established
        // oversampled response once drive reaches 1 dB.
        let topology = smooth_atomic(
            &self.current_topology,
            Self::topology_target(drive_db),
            self.topology_smoothing,
        ) as f32;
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
            let dry_oversampled = 0.5 * (midpoint + dry);
            let shape = |value: f32| {
                let saturated = (value * drive).tanh() / drive.max(1.0).tanh();
                value * (1.0 - amount) + saturated * amount
            };
            let oversampled = 0.5 * (shape(midpoint) + shape(dry));
            let prior_wet = f32::from_bits(self.previous_wet[channel].load(Ordering::Relaxed));
            let prior_dry_oversampled =
                f32::from_bits(self.previous_dry_oversampled[channel].load(Ordering::Relaxed));
            let aligned_wet = 0.5 * (oversampled + prior_wet) * trim;
            let aligned_dry = 0.5 * (dry_oversampled + prior_dry_oversampled);
            let raw_wet = dry * trim;
            let raw_mix = dry * (1.0 - mix) + raw_wet * mix;
            let aligned_mix = aligned_dry * (1.0 - mix) + aligned_wet * mix;
            self.previous_input[channel].store(dry.to_bits(), Ordering::Relaxed);
            self.previous_dry_oversampled[channel]
                .store(dry_oversampled.to_bits(), Ordering::Relaxed);
            self.previous_wet[channel].store(oversampled.to_bits(), Ordering::Relaxed);
            let output = if drive_db == 0.0 {
                raw_mix
            } else {
                raw_mix * (1.0 - topology) + aligned_mix * topology
            };
            *sample = flush_denormal_f32(output);
        }
    }
    fn topology_target(drive_db: f64) -> f64 {
        let transition = drive_db.clamp(0.0, 1.0);
        transition * transition * (3.0 - 2.0 * transition)
    }

    /// Clears oversampling filter history without changing parameters.
    pub fn reset(&self) {
        for state in self
            .previous_input
            .iter()
            .chain(self.previous_dry_oversampled.iter())
            .chain(self.previous_wet.iter())
        {
            state.store(0, Ordering::Relaxed);
        }
        self.current_drive_db.store(self.drive_db.load());
        self.current_topology
            .store(Self::topology_target(self.drive_db.load()));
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
    /// Four-times oversampled true peak in dBTP.
    pub true_peak_dbtp: f64,
}

/// Regularly sampled BS.1770 three-second loudness windows for offline analysis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ShortTermLoudnessSeries {
    /// Center of the first complete window, relative to the rendered range.
    pub first_frame: u64,
    /// Distance in frames between successive window centers.
    pub interval_frames: u64,
    /// LUFS per window; undefined loudness is represented by `None`, not zero.
    pub values: Vec<Option<f64>>,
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
///
/// Loudness channel weights are defined for mono and stereo. The input API
/// does not carry a channel layout, so multichannel input currently sums every
/// channel with unity weight and should not be treated as BS.1770 multichannel.
pub fn analyze_interleaved(
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    kind: AnalysisKind,
) -> AnalysisSummary {
    analyze_interleaved_inner(samples, channels, sample_rate, kind, None)
}

/// Measures the full offline mix and its bounded short-term series in the same pass.
pub fn analyze_interleaved_with_short_term_series(
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
) -> (AnalysisSummary, Option<ShortTermLoudnessSeries>) {
    const MAX_POINTS: usize = 480;
    let frames = samples.len() / usize::from(channels.max(1));
    let window = sample_rate as usize * 3;
    let step = ((f64::from(sample_rate) * 0.1).round() as usize).max(1);
    let mut series = (sample_rate > 0 && frames >= window).then(|| {
        let steps = (frames - window) / step + 1;
        let stride = step * steps.div_ceil(MAX_POINTS).max(5);
        ShortTermLoudnessSeries {
            first_frame: (window / 2) as u64,
            interval_frames: stride as u64,
            values: Vec::with_capacity((frames - window) / stride + 1),
        }
    });
    let summary = analyze_interleaved_inner(
        samples,
        channels,
        sample_rate,
        AnalysisKind::Full,
        series.as_mut(),
    );
    (summary, series)
}

fn analyze_interleaved_inner(
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
    kind: AnalysisKind,
    series: Option<&mut ShortTermLoudnessSeries>,
) -> AnalysisSummary {
    let channel_count = usize::from(channels.max(1));
    let frames = samples.len() / channel_count;
    let wants_loudness = matches!(kind, AnalysisKind::Full | AnalysisKind::Loudness);
    let wants_spectrum = matches!(kind, AnalysisKind::Full | AnalysisKind::Spectrum);
    let wants_diagnostics = matches!(kind, AnalysisKind::Full | AnalysisKind::Diagnostics);
    AnalysisSummary {
        kind,
        sample_rate,
        channels,
        frames: frames as u64,
        loudness: wants_loudness
            .then(|| loudness_interleaved(samples, channel_count, sample_rate, series)),
        spectrum: wants_spectrum.then(|| spectrum(samples, channel_count, sample_rate)),
        diagnostics: wants_diagnostics
            .then(|| diagnostics_interleaved(samples, channel_count, sample_rate)),
        embedding: None,
    }
}

fn loudness_interleaved(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
    mut series: Option<&mut ShortTermLoudnessSeries>,
) -> LoudnessSummary {
    let block = ((sample_rate as f64 * 0.4).round() as usize).max(1);
    let step = ((sample_rate as f64 * 0.1).round() as usize).max(1);
    let short = ((sample_rate as f64 * 3.0).round() as usize).max(1);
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
    let mut filters = (0..channels)
        .map(|_| (Biquad::new(shelf), Biquad::new(high_pass)))
        .collect::<Vec<_>>();
    let mut block_ring = std::collections::VecDeque::with_capacity(block);
    let mut short_ring = std::collections::VecDeque::with_capacity(short);
    let (mut block_sum, mut short_sum) = (0.0, 0.0);
    let mut energies = Vec::with_capacity(samples.len() / channels / step);
    let mut max_short = None;
    for (frame_index, frame) in samples.chunks_exact(channels).enumerate() {
        let energy = frame
            .iter()
            .zip(&mut filters)
            .map(|(sample, (first, second))| {
                let weighted = second.process(first.process(f64::from(*sample)));
                weighted * weighted
            })
            .sum::<f64>()
            .sqrt();
        block_ring.push_back(energy * energy);
        block_sum += energy * energy;
        if block_ring.len() > block {
            block_sum -= block_ring.pop_front().unwrap_or_default();
        }
        short_ring.push_back(energy * energy);
        short_sum += energy * energy;
        if short_ring.len() > short {
            short_sum -= short_ring.pop_front().unwrap_or_default();
        }
        let frames = frame_index + 1;
        if block_ring.len() == block && (frames - block).is_multiple_of(step) {
            energies.push(block_sum / block as f64);
        }
        if short_ring.len() == short && (frames - short).is_multiple_of(step) {
            let value = energy_to_lufs(short_sum / short as f64);
            if let Some(series) = series.as_deref_mut()
                && ((frames - short) as u64).is_multiple_of(series.interval_frames)
            {
                series.values.push(value.is_finite().then_some(value));
            }
            if value.is_finite() {
                max_short = Some(max_short.map_or(value, |current: f64| current.max(value)));
            }
        }
    }
    let absolute: Vec<f64> = energies
        .into_iter()
        .filter(|energy| energy_to_lufs(*energy) >= -70.0)
        .collect();
    let preliminary = mean(&absolute);
    let relative_gate = energy_to_lufs(preliminary) - 10.0;
    let gated: Vec<f64> = absolute
        .into_iter()
        .filter(|energy| energy_to_lufs(*energy) >= relative_gate)
        .collect();
    let integrated = mean(&gated);
    let true_peak = (0..channels)
        .map(|channel| true_peak_interleaved(samples, channels, channel))
        .fold(0.0, f64::max);
    LoudnessSummary {
        integrated_lufs: (integrated > 0.0).then(|| energy_to_lufs(integrated)),
        max_short_term_lufs: max_short,
        true_peak_dbtp: linear_to_db(true_peak),
    }
}

fn true_peak_interleaved(samples: &[f32], channels: usize, channel: usize) -> f64 {
    const TAPS: usize = 49;
    const FACTOR: usize = 4;
    let frames = samples.len() / channels;
    let mut phase_weights = [[0.0; 13]; FACTOR];
    let mut phase_lengths = [0; FACTOR];
    for tap in 0..TAPS {
        let distance = tap as f64 - (TAPS as f64 - 1.0) / 2.0;
        let argument = distance * std::f64::consts::PI / FACTOR as f64;
        let sinc = if argument.abs() < f64::EPSILON {
            1.0
        } else {
            argument.sin() / argument
        };
        let window =
            0.5 * (1.0 - (2.0 * std::f64::consts::PI * tap as f64 / (TAPS - 1) as f64).cos());
        let phase = tap % FACTOR;
        let index = phase_lengths[phase];
        phase_weights[phase][index] = sinc * window;
        phase_lengths[phase] += 1;
    }
    let mut peak = (0..frames)
        .map(|frame| f64::from(samples[frame * channels + channel]).abs())
        .fold(0.0, f64::max);
    for frame in 0..frames.saturating_add(12) {
        for (weights, &length) in phase_weights.iter().zip(&phase_lengths) {
            let mut value = 0.0;
            for (tap, &weight) in weights.iter().take(length).enumerate() {
                let source = frame as isize - tap as isize;
                if source >= 0 && (source as usize) < frames {
                    value += f64::from(samples[source as usize * channels + channel]) * weight;
                }
            }
            peak = peak.max(value.abs());
        }
    }
    peak
}

// Coefficients follow the BS.1770 K-weighting transfer functions and are
// recalculated for the project rate using the bilinear-transform formulas.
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
    let k = (std::f64::consts::PI * frequency / sample_rate).tan();
    let vh = 10.0_f64.powf(gain_db / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    Coefficients {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    }
}

fn high_pass_coefficients(sample_rate: f64, frequency: f64, q: f64) -> Coefficients {
    let k = (std::f64::consts::PI * frequency / sample_rate).tan();
    let a0 = 1.0 + k / q + k * k;
    Coefficients {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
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

#[cfg(test)]
mod short_term_series_tests {
    use super::*;

    #[test]
    fn measures_complete_three_second_windows_at_their_centers() {
        let rate = 48_000;
        let samples: Vec<_> = (0..4 * rate)
            .map(|i| (i as f32 * std::f32::consts::TAU / 48.0).sin() * 0.1)
            .collect();
        let (summary, series) = analyze_interleaved_with_short_term_series(&samples, 1, rate);
        let series = series.unwrap();
        assert_eq!(series.first_frame, 72_000);
        assert_eq!(series.interval_frames, 24_000);
        assert_eq!(series.values.len(), 3);
        for value in series.values {
            assert!((value.unwrap() + 23.0).abs() < 0.2);
        }
        assert_eq!(
            summary,
            analyze_interleaved(&samples, 1, rate, AnalysisKind::Full)
        );
    }

    #[test]
    fn preserves_silence_and_omits_incomplete_windows() {
        let samples = vec![0.0; 144_000];
        assert!(
            analyze_interleaved_with_short_term_series(&samples[1..], 1, 48_000)
                .1
                .is_none()
        );
        let series = analyze_interleaved_with_short_term_series(&samples, 1, 48_000)
            .1
            .unwrap();
        assert_eq!(series.values, [None]);
    }

    #[test]
    fn long_audio_is_sampled_across_the_range_at_a_bounded_resolution() {
        let rate = 1_000;
        let samples = vec![0.0; 600 * rate as usize];
        let series = analyze_interleaved_with_short_term_series(&samples, 1, rate)
            .1
            .unwrap();
        assert!(series.values.len() <= 480);
        let last = series.first_frame + series.interval_frames * (series.values.len() - 1) as u64;
        assert!(last <= 598_500 && 598_500 - last < series.interval_frames);
    }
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

#[cfg(test)]
fn true_peak_oversampled(samples: &[f64]) -> f64 {
    const TAPS: usize = 49;
    const FACTOR: usize = 4;
    let mut phase_weights = [[0.0; 13]; FACTOR];
    let mut phase_lengths = [0; FACTOR];
    for tap in 0..TAPS {
        let distance = tap as f64 - (TAPS as f64 - 1.0) / 2.0;
        let argument = distance * std::f64::consts::PI / FACTOR as f64;
        let sinc = if argument.abs() < f64::EPSILON {
            1.0
        } else {
            argument.sin() / argument
        };
        let window =
            0.5 * (1.0 - (2.0 * std::f64::consts::PI * tap as f64 / (TAPS - 1) as f64).cos());
        let phase = tap % FACTOR;
        let index = phase_lengths[phase];
        phase_weights[phase][index] = sinc * window;
        phase_lengths[phase] += 1;
    }
    let mut peak = samples
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0, f64::max);
    for frame in 0..samples.len().saturating_add(12) {
        for (weights, &length) in phase_weights.iter().zip(&phase_lengths) {
            let mut value = 0.0;
            for (tap, &weight) in weights.iter().take(length).enumerate() {
                let source = frame as isize - tap as isize;
                if source >= 0 && (source as usize) < samples.len() {
                    value += samples[source as usize] * weight;
                }
            }
            peak = peak.max(value.abs());
        }
    }
    peak
}

fn spectrum(samples: &[f32], channels: usize, sample_rate: u32) -> SpectrumSummary {
    const MAX_WINDOW: usize = 4096;
    const BAND_COUNT: usize = 5;
    let frames = samples.len() / channels;
    if frames == 0 {
        return empty_spectrum();
    }

    let mut band_power = [0.0; BAND_COUNT];
    let mut weighted_frequency = 0.0;
    let mut magnitude_sum = 0.0;
    let mut channel_peak = 0.0_f64;
    let mut total_square = 0.0;

    for channel in 0..channels {
        for segment_start in (0..frames).step_by(MAX_WINDOW) {
            let segment_end = (segment_start + MAX_WINDOW).min(frames);
            let segment = (segment_start..segment_end)
                .map(|frame_index| {
                    let sample = f64::from(samples[frame_index * channels + channel]);
                    channel_peak = channel_peak.max(sample.abs());
                    total_square += sample * sample;
                    sample
                })
                .collect::<Vec<_>>();
            let fft_size = segment.len().next_power_of_two().max(2);
            let mut fft = vec![(0.0, 0.0); fft_size];
            let use_hann = segment.len() >= 4;
            let mut window_square_sum = 0.0;
            let mut window_sum = 0.0;
            for (index, &sample) in segment.iter().enumerate() {
                let window = if use_hann {
                    0.5 - 0.5
                        * (2.0 * std::f64::consts::PI * index as f64 / (segment.len() - 1) as f64)
                            .cos()
                } else {
                    1.0
                };
                fft[index].0 = sample * window;
                window_square_sum += window * window;
                window_sum += window;
            }
            fft_radix2(&mut fft);

            let duration_weight = segment.len() as f64 / frames as f64;
            let power_scale = duration_weight / (fft_size as f64 * window_square_sum);
            let magnitude_scale = duration_weight * 2.0 / window_sum;
            let bin_hz = sample_rate as f64 / fft_size as f64;
            for (bin, &(real, imaginary)) in fft.iter().enumerate().take(fft_size / 2 + 1).skip(1) {
                let frequency = bin as f64 * bin_hz;
                if frequency < 20.0 || frequency > sample_rate as f64 / 2.0 {
                    continue;
                }
                let edge_bin = bin == fft_size / 2;
                let one_sided_scale = if edge_bin { 1.0 } else { 2.0 };
                let magnitude = real.hypot(imaginary);
                let bin_power = magnitude * magnitude * power_scale * one_sided_scale;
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
                band_power[band] += bin_power;
                let normalized_magnitude = magnitude * magnitude_scale;
                weighted_frequency += frequency * normalized_magnitude;
                magnitude_sum += normalized_magnitude;
            }
        }
    }

    let channel_normalization = channels as f64;
    let rms = (total_square / (frames as f64 * channel_normalization)).sqrt();
    SpectrumSummary {
        bands: BandEnergySummary {
            low_db: power_to_db(band_power[0] / channel_normalization),
            low_mid_db: power_to_db(band_power[1] / channel_normalization),
            mid_db: power_to_db(band_power[2] / channel_normalization),
            high_mid_db: power_to_db(band_power[3] / channel_normalization),
            high_db: power_to_db(band_power[4] / channel_normalization),
        },
        centroid_hz: if magnitude_sum > 0.0 {
            weighted_frequency / magnitude_sum
        } else {
            0.0
        },
        crest_factor_db: if rms > 0.0 {
            20.0 * (channel_peak / rms).log10()
        } else {
            0.0
        },
    }
}

fn empty_spectrum() -> SpectrumSummary {
    SpectrumSummary {
        bands: BandEnergySummary {
            low_db: -120.0,
            low_mid_db: -120.0,
            mid_db: -120.0,
            high_mid_db: -120.0,
            high_db: -120.0,
        },
        centroid_hz: 0.0,
        crest_factor_db: 0.0,
    }
}

/// Transforms complex samples in place. The input length must be a nonzero power of two.
pub fn fft_radix2(values: &mut [(f64, f64)]) {
    assert!(values.len().is_power_of_two());
    let length = values.len();
    debug_assert!(length.is_power_of_two());
    let mut reversed = 0;
    for index in 1..length {
        let mut bit = length >> 1;
        while reversed & bit != 0 {
            reversed ^= bit;
            bit >>= 1;
        }
        reversed ^= bit;
        if index < reversed {
            values.swap(index, reversed);
        }
    }

    let mut block = 2;
    while block <= length {
        let half = block / 2;
        let angle = -2.0 * std::f64::consts::PI / block as f64;
        let (step_real, step_imaginary) = (angle.cos(), angle.sin());
        for start in (0..length).step_by(block) {
            let (mut twiddle_real, mut twiddle_imaginary) = (1.0, 0.0);
            for offset in 0..half {
                let even = values[start + offset];
                let odd = values[start + offset + half];
                let product = (
                    odd.0 * twiddle_real - odd.1 * twiddle_imaginary,
                    odd.0 * twiddle_imaginary + odd.1 * twiddle_real,
                );
                values[start + offset] = (even.0 + product.0, even.1 + product.1);
                values[start + offset + half] = (even.0 - product.0, even.1 - product.1);
                (twiddle_real, twiddle_imaginary) = (
                    twiddle_real * step_real - twiddle_imaginary * step_imaginary,
                    twiddle_real * step_imaginary + twiddle_imaginary * step_real,
                );
            }
        }
        block *= 2;
    }
}

fn diagnostics_interleaved(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
) -> DiagnosticSummary {
    let silence_threshold = 10.0_f64.powf(-60.0 / 20.0);
    let minimum_silence = (sample_rate / 10) as usize;
    let mut silence = Vec::new();
    let mut clipping = Vec::new();
    let (mut silence_start, mut clipping_start) = (None, None);
    for (index, frame) in samples.chunks_exact(channels).enumerate() {
        let peak = frame
            .iter()
            .map(|sample| f64::from(*sample).abs())
            .fold(0.0, f64::max);
        update_run(
            &mut silence,
            &mut silence_start,
            index,
            peak <= silence_threshold,
            minimum_silence,
        );
        update_run(
            &mut clipping,
            &mut clipping_start,
            index,
            peak >= 0.999_969,
            3,
        );
    }
    let end = samples.len() / channels;
    finish_run(&mut silence, silence_start, end, minimum_silence);
    finish_run(&mut clipping, clipping_start, end, 3);
    DiagnosticSummary { silence, clipping }
}

fn update_run(
    result: &mut Vec<FrameRange>,
    start: &mut Option<usize>,
    index: usize,
    matches: bool,
    minimum: usize,
) {
    if matches {
        start.get_or_insert(index);
    } else if let Some(begin) = start.take() {
        finish_run(result, Some(begin), index, minimum);
    }
}

fn finish_run(result: &mut Vec<FrameRange>, start: Option<usize>, end: usize, minimum: usize) {
    if let Some(begin) = start.filter(|begin| end.saturating_sub(*begin) >= minimum) {
        result.push(FrameRange {
            start_frame: begin as u64,
            end_frame: end as u64,
        });
    }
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

    /// Reconstructed peak of a signal by 16-times windowed-sinc oversampling.
    fn reconstructed_peak(samples: &[f32]) -> f32 {
        let mut peak = 0.0_f32;
        for index in 32..samples.len().saturating_sub(32) {
            for step in 0..16 {
                let at = index as f64 + step as f64 / 16.0;
                let mut value = 0.0_f64;
                for (tap, &sample) in samples.iter().enumerate().take(index + 32).skip(index - 31) {
                    let x = at - tap as f64;
                    let sinc = if x.abs() < 1e-12 {
                        1.0
                    } else {
                        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
                    };
                    let w = 0.5 + 0.5 * (std::f64::consts::PI * x / 32.0).cos();
                    value += f64::from(sample) * sinc * w;
                }
                peak = peak.max(value.abs() as f32);
            }
        }
        peak
    }

    #[test]
    fn limiter_holds_the_ceiling_between_samples() {
        // A quarter-rate sine sampled at 45 degrees peaks 3 dB above its samples.
        let limiter = Limiter::new(48_000);
        assert!(limiter.set_parameter("ceiling_db", -6.0));
        let ceiling = db_to_linear(-6.0);
        let mut output = Vec::new();
        for frame in 0..4_000 {
            let phase = std::f32::consts::FRAC_PI_2 * frame as f32 + std::f32::consts::FRAC_PI_4;
            let (mut left, mut right) = (phase.sin() * 2.0, phase.sin() * 2.0);
            limiter.process_frame(&mut left, &mut right);
            output.push(left);
        }
        let peak = reconstructed_peak(&output[1_000..]);
        assert!(
            peak <= ceiling * 1.03,
            "true peak {peak} exceeds ceiling {ceiling}"
        );
        assert!(peak > ceiling * 0.8, "limiter over-reduced to {peak}");
    }

    #[test]
    fn limiter_ramps_gain_across_the_lookahead_instead_of_stepping() {
        let limiter = Limiter::new(48_000);
        assert!(limiter.set_parameter("ceiling_db", -6.0));
        assert!(limiter.set_parameter("lookahead_ms", 5.0));
        let delay = limiter.latency_samples() as usize;
        let input: Vec<f32> = (0..6_000)
            .map(|frame| {
                let level = if (2_000..4_000).contains(&frame) {
                    2.0
                } else {
                    0.2
                };
                (std::f32::consts::TAU * 100.0 * frame as f32 / 48_000.0).sin() * level
            })
            .collect();
        let output: Vec<f32> = input
            .iter()
            .map(|sample| {
                let (mut left, mut right) = (*sample, *sample);
                limiter.process_frame(&mut left, &mut right);
                left
            })
            .collect();
        let mut previous: Option<f32> = None;
        let mut largest_step = 0.0_f32;
        for frame in delay..output.len() {
            let source = input[frame - delay];
            if source.abs() < 0.05 {
                previous = None;
                continue;
            }
            let gain = output[frame] / source;
            if let Some(prior) = previous {
                largest_step = largest_step.max((gain - prior).abs());
            }
            previous = Some(gain);
        }
        assert!(
            largest_step < 0.02,
            "gain jumped by {largest_step} in one sample"
        );
    }

    #[test]
    fn saturator_is_transparent_at_zero_and_adds_harmonics_with_drive() {
        let transparent = Saturator::new(48_000);
        for frame in 0..1_000 {
            let input = (std::f32::consts::TAU * 1_000.0 * frame as f32 / 48_000.0).sin() * 0.3;
            let (mut left, mut right) = (input, input);
            transparent.process_frame(&mut left, &mut right);
            assert_eq!(left.to_bits(), input.to_bits());
            assert_eq!(right.to_bits(), input.to_bits());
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
    fn three_band_eq_boosts_each_rbj_band_without_inverting_the_mid_band() {
        fn measure(frequency: f64, band: &str) -> f64 {
            let mut eq = ThreeBandEq::new(48_000);
            assert!(eq.set_parameter(band, 12.0));
            let mut input_energy = 0.0;
            let mut output_energy = 0.0;
            for frame in 0..48_000 {
                let input =
                    (std::f64::consts::TAU * frequency * frame as f64 / 48_000.0).sin() as f32;
                let mut output = [input, input];
                eq.process_stereo(&mut output);
                if frame > 24_000 {
                    input_energy += f64::from(input * input);
                    output_energy += f64::from(output[0] * output[0]);
                }
            }
            10.0 * (output_energy / input_energy).log10()
        }
        assert!(measure(60.0, "low_gain_db") > 10.0);
        assert!(measure(1_000.0, "mid_gain_db") > 10.0);
        assert!(measure(12_000.0, "high_gain_db") > 10.0);
    }

    #[test]
    fn three_band_eq_skips_unchanged_parameters_and_recomputes_only_the_affected_section() {
        let mut eq = ThreeBandEq::new(48_000);
        let initial = eq.coefficient_recomputes;
        assert_eq!(initial, [1, 1, 1]);

        assert!(eq.set_parameter("low_gain_db", 0.0));
        assert_eq!(eq.coefficient_recomputes, initial);

        assert!(eq.set_parameter("low_gain_db", 6.0));
        assert_eq!(
            eq.coefficient_recomputes,
            [initial[0] + 1, initial[1], initial[2]]
        );

        assert!(eq.set_parameter("mid_frequency_hz", 2_000.0));
        assert_eq!(
            eq.coefficient_recomputes,
            [initial[0] + 1, initial[1] + 1, initial[2]]
        );

        assert!(eq.set_parameter("high_gain_db", -6.0));
        assert_eq!(
            eq.coefficient_recomputes,
            [initial[0] + 1, initial[1] + 1, initial[2] + 1]
        );
    }

    #[test]
    fn saturator_dry_and_linearized_wet_paths_share_the_oversampling_filter() {
        let make = |mix| {
            let saturator = Saturator::new(48_000);
            assert!(saturator.set_parameter("drive_db", 36.0));
            assert!(saturator.set_parameter("mix", mix));
            for _ in 0..5_000 {
                let (mut left, mut right) = (0.0, 0.0);
                saturator.process_frame(&mut left, &mut right);
            }
            saturator
        };
        let dry = make(0.0);
        let wet = make(1.0);
        let mut dry_response = Vec::new();
        let mut wet_response = Vec::new();
        for frame in 0..8 {
            let input = if frame == 0 { 0.000001 } else { 0.0 };
            let (mut dry_out, mut wet_out) = (input, input);
            dry.process_frame(&mut dry_out, &mut 0.0);
            wet.process_frame(&mut wet_out, &mut 0.0);
            dry_response.push(dry_out);
            wet_response.push(wet_out);
        }
        let expected_linear_gain = db_to_linear(36.0);
        for (dry, wet) in dry_response.iter().zip(wet_response) {
            assert!(
                (wet - dry * expected_linear_gain).abs() < 2.0e-8,
                "dry={dry}, wet={wet}"
            );
        }
        let expected = [0.000000375, 0.0000005, 0.000000125];
        for (actual, expected) in dry_response.iter().zip(expected) {
            assert!((actual - expected).abs() < 2.0e-8);
        }
    }

    #[test]
    fn saturator_near_zero_drive_automation_keeps_the_bypass_path_continuous() {
        let saturator = Saturator::new(48_000);
        assert!(saturator.set_parameter("mix", 0.0));
        for _ in 0..5_000 {
            let (mut left, mut right) = (0.0, 0.0);
            saturator.process_frame(&mut left, &mut right);
        }
        assert!(saturator.set_parameter("drive_db", 12.0));

        for frame in 0..32 {
            let input = if frame % 2 == 0 { 0.8_f32 } else { -0.8_f32 };
            let (mut left, mut right) = (input, input);
            saturator.process_frame(&mut left, &mut right);
            assert!(
                (left - input).abs() < 0.02,
                "near-zero drive changed a dry bypass sample by {} at frame {frame}",
                (left - input).abs()
            );
        }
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
        let preamp = Preamp::new(48_000);
        let mut outputs = [[0.25_f32, -0.25_f32]; 7];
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
                let [left, right] = &mut outputs[6];
                preamp.process_frame(left, right);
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
    fn scoped_note_off_keeps_same_pitch_live_and_other_channel_voices_held() {
        let synth = PolySynth::new(48_000);
        assert!(synth.set_parameter("release_ms", 5.0));

        // Live input may start before the timeline reaches the same pitch.
        synth.note_on_scoped(60, 100, 16);
        synth.note_on_scoped(60, 100, 0);
        synth.note_on_scoped(60, 100, 17);
        assert_eq!(synth.active_voice_count(), 3);
        assert!(synth.has_live_notes());

        synth.note_off_scoped(60, 0);
        let held_scopes: Vec<_> = synth
            .voices
            .iter()
            .filter(|voice| voice.note.load(Ordering::Acquire) == 60)
            .filter(|voice| voice.key_down.load(Ordering::Acquire))
            .map(|voice| voice.scope.load(Ordering::Acquire))
            .collect();
        assert_eq!(held_scopes, [16, 17]);
        assert!(synth.has_live_notes());

        // Finishing the timeline release tail must not affect live ownership.
        for _ in 0..2_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 2);
        assert!(synth.has_live_notes());

        synth.note_off_scoped(60, 16);
        let held_live_scopes: Vec<_> = synth
            .voices
            .iter()
            .filter(|voice| voice.note.load(Ordering::Acquire) == 60)
            .filter(|voice| voice.key_down.load(Ordering::Acquire))
            .map(|voice| voice.scope.load(Ordering::Acquire))
            .collect();
        assert_eq!(held_live_scopes, [17]);
        assert!(synth.has_live_notes());

        synth.note_off_scoped(60, 17);
        for _ in 0..20_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 0);
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn sustain_held_live_voice_remains_visible_after_key_up() {
        let synth = PolySynth::new(48_000);
        synth.note_on_scoped(60, 100, 16);
        synth.control_change_scoped(64, 127, 16);
        synth.note_off_scoped(60, 16);

        assert!(!synth.voices[0].key_down.load(Ordering::Acquire));
        assert!(synth.has_live_notes());

        synth.control_change_scoped(64, 0, 16);
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn scoped_sustain_and_all_notes_off_leave_other_synth_scopes_held() {
        let synth = PolySynth::new(48_000);
        synth.control_change_scoped(64, 127, 16);
        synth.note_on_scoped(60, 100, 16);
        synth.note_on_scoped(60, 100, 0);
        synth.note_off_scoped(60, 16);

        synth.control_change_scoped(64, 0, 0);
        synth.control_change_scoped(123, 0, 0);
        assert!(synth.has_live_notes());
        assert!(!synth.voices.iter().any(|voice| {
            voice.scope.load(Ordering::Acquire) == 0
                && voice.note.load(Ordering::Acquire) == 60
                && voice.key_down.load(Ordering::Acquire)
        }));
        assert!(synth.voices.iter().any(|voice| {
            voice.scope.load(Ordering::Acquire) == 16
                && voice.note.load(Ordering::Acquire) == 60
                && !voice.key_down.load(Ordering::Acquire)
                && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                    != EnvelopeStage::Release
        }));

        synth.note_off_scoped(60, 0);
        assert!(synth.has_live_notes());
        synth.control_change_scoped(64, 0, 16);
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn reserved_live_voice_protects_note_publication_from_timeline_reset() {
        let synth = PolySynth::new(48_000);
        let voice = &synth.voices[0];
        voice.note.store(SYNTH_VOICE_RESERVED, Ordering::Release);
        voice.scope.store(0, Ordering::Release);
        voice.key_down.store(false, Ordering::Release);
        assert!(synth.has_live_notes());
        voice.note.store(SYNTH_VOICE_FREE, Ordering::Release);
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn synth_gain_display_and_render_value_share_one_packed_snapshot() {
        let synth = PolySynth::new(48_000);
        for requested in [-60.0, -12.345_678_9, 0.0, 12.0] {
            assert!(synth.set_parameter("gain_db", requested));
            let packed = synth.gain.load(Ordering::Acquire);
            let db = f32::from_bits(packed as u32);
            let linear = f32::from_bits((packed >> 32) as u32);
            assert!((f64::from(db) - requested).abs() < 1.0e-5);
            assert!((f64::from(linear) - 10.0_f64.powf(requested / 20.0)).abs() < 2.0e-7);
            assert_eq!(synth.parameter("gain_db"), Some(f64::from(db)));
        }
        let before_invalid = synth.gain.load(Ordering::Acquire);
        assert!(!synth.set_parameter("gain_db", 12.000_1));
        assert_eq!(synth.gain.load(Ordering::Acquire), before_invalid);
    }

    #[test]
    fn synth_steals_another_voice_when_the_oldest_is_owned_by_rendering() {
        let synth = PolySynth::new(48_000);
        for note in 40..40 + SYNTH_VOICE_COUNT as u8 {
            synth.note_on(note, 100);
        }
        let oldest_index = synth
            .voices
            .iter()
            .enumerate()
            .min_by_key(|(_, voice)| voice.age.load(Ordering::Acquire))
            .map(|(index, _)| index)
            .unwrap();
        let oldest_note = synth.voices[oldest_index].note.load(Ordering::Acquire);
        let next_oldest_note = synth
            .voices
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != oldest_index)
            .min_by_key(|(_, voice)| voice.age.load(Ordering::Acquire))
            .map(|(_, voice)| voice.note.load(Ordering::Acquire))
            .unwrap();
        synth.voices[oldest_index]
            .processing
            .store(true, Ordering::Release);

        synth.note_on(100, 127);

        assert!(synth.has_voice_for_note(100));
        assert!(synth.has_voice_for_note(oldest_note));
        assert!(!synth.has_voice_for_note(next_oldest_note));
        assert_eq!(synth.active_voice_count(), SYNTH_VOICE_COUNT);
        synth.voices[oldest_index]
            .processing
            .store(false, Ordering::Release);
    }

    #[test]
    fn zero_sustain_voice_follows_decay_before_freeing_the_voice() {
        let synth = PolySynth::new(48_000);
        assert!(synth.set_parameter("attack_ms", 0.1));
        assert!(synth.set_parameter("decay_ms", 1_000.0));
        assert!(synth.set_parameter("sustain", 0.0));
        synth.note_on(60, 127);
        let mut early_energy = 0.0_f64;
        for _ in 0..1_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
            early_energy += f64::from(left * left + right * right);
        }
        assert_eq!(synth.active_voice_count(), 1);
        let mut later_energy = 0.0_f64;
        for _ in 0..40_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
            later_energy += f64::from(left * left + right * right);
        }
        assert_eq!(synth.active_voice_count(), 1);
        assert!(later_energy < early_energy * 40.0);
        for _ in 0..700_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn concurrent_note_events_and_rendering_release_every_published_voice() {
        let synth = std::sync::Arc::new(PolySynth::new(48_000));
        assert!(synth.set_parameter("release_ms", 1.0));
        let event_synth = std::sync::Arc::clone(&synth);
        let events = std::thread::spawn(move || {
            for _ in 0..2_000 {
                event_synth.note_on(60, 100);
                event_synth.note_off(60);
            }
        });
        for _ in 0..100_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        events.join().unwrap();
        for _ in 0..SYNTH_VOICE_COUNT {
            synth.note_off(60);
        }
        for _ in 0..50_000 {
            let (mut left, mut right) = (0.0, 0.0);
            synth.process_frame(&mut left, &mut right);
        }
        assert_eq!(synth.active_voice_count(), 0);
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
    fn changing_bend_range_updates_an_existing_bend() {
        let synth = PolySynth::new(48_000);
        synth.pitch_bend(16_383);
        synth.set_pitch_bend_range(12);
        let ratio = f64::from_bits(synth.pitch_bend_ratio.load(Ordering::Acquire));
        assert!((ratio - 2.0).abs() < 1e-12);
        synth.set_pitch_bend_range(1);
        let ratio = f64::from_bits(synth.pitch_bend_ratio.load(Ordering::Acquire));
        assert!((ratio - 2.0_f64.powf(1.0 / 12.0)).abs() < 1e-12);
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
    fn sustain_pedal_off_releases_busy_attack_and_decay_voices() {
        for (attack_ms, frames_to_decay, expected_stage) in [
            (5_000.0, 0, EnvelopeStage::Attack),
            (0.1, 64, EnvelopeStage::Decay),
        ] {
            let synth = PolySynth::new(48_000);
            assert!(synth.set_parameter("attack_ms", attack_ms));
            assert!(synth.set_parameter("decay_ms", 5_000.0));
            assert!(synth.set_parameter("release_ms", 1.0));
            synth.control_change(64, 127);
            synth.note_on(60, 100);
            for _ in 0..frames_to_decay {
                synth.process_frame(&mut 0.0, &mut 0.0);
            }
            synth.note_off(60);
            let voice = &synth.voices[0];
            assert_eq!(
                EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire)),
                expected_stage
            );

            let generation = voice.generation.load(Ordering::Acquire);
            voice.processing.store(true, Ordering::Release);
            synth.control_change(64, 0);
            assert_eq!(
                voice.pending_release_generation.load(Ordering::Acquire),
                generation,
                "pedal-off release is queued for the busy voice generation"
            );
            voice.processing.store(false, Ordering::Release);

            for _ in 0..1_024 {
                synth.process_frame(&mut 0.0, &mut 0.0);
            }
            assert_eq!(
                synth.active_voice_count(),
                0,
                "long {expected_stage:?} must not survive pedal-off"
            );
        }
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
    fn synth_filter_lookup_interpolates_between_precomputed_entries() {
        let synth = PolySynth::new(48_000);
        let last = synth.filter_g_table.len() - 1;
        let step = (synth.filter_max_cutoff - synth.filter_min_cutoff) / last as f64;
        let cutoff = synth.filter_min_cutoff + (last as f64 - 1.5) * step;
        let expected = (std::f64::consts::PI * cutoff / synth.sample_rate).tan();
        let interpolated = synth.filter_g_for_cutoff(cutoff);
        let nearest_index = ((cutoff - synth.filter_min_cutoff) / step).round() as usize;
        let nearest = synth.filter_g_table[nearest_index];

        assert!((interpolated - expected).abs() < 1.0e-5);
        assert!((interpolated - expected).abs() < (nearest - expected).abs() * 0.01);
        assert_eq!(
            synth.filter_g_for_cutoff(synth.filter_min_cutoff),
            synth.filter_g_table[0]
        );
        assert_eq!(
            synth.filter_g_for_cutoff(synth.filter_max_cutoff),
            synth.filter_g_table[last]
        );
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
    fn bs1770_filter_coefficients_match_48khz_reference() {
        let shelf = high_shelf_coefficients(
            48_000.0,
            1_681.974_450_955_533,
            3.999_843_853_973_347,
            0.707_175_236_955_419_6,
        );
        assert!((shelf.b0 - 1.535_124_859_586_97).abs() < 1e-12);
        assert!((shelf.b1 - -2.691_696_189_406_38).abs() < 1e-12);
        assert!((shelf.b2 - 1.198_392_810_852_85).abs() < 1e-12);
        assert!((shelf.a1 - -1.690_659_293_182_41).abs() < 1e-12);
        assert!((shelf.a2 - 0.732_480_774_215_85).abs() < 1e-12);
        let rlb = high_pass_coefficients(48_000.0, 38.135_470_876_024_44, 0.500_327_037_323_877_3);
        assert_eq!(rlb.b0, 1.0);
        assert_eq!(rlb.b1, -2.0);
        assert_eq!(rlb.b2, 1.0);
        assert!((rlb.a1 - -1.990_047_454_833_98).abs() < 1e-12);
        assert!((rlb.a2 - 0.990_072_250_366_21).abs() < 1e-12);
    }

    #[test]
    fn stereo_loudness_and_true_peak_preserve_antiphase_channels() {
        let sample_rate = 48_000_u32;
        let mono: Vec<f32> = (0..sample_rate * 5)
            .map(|index| {
                (0.1_f64
                    * (2.0 * std::f64::consts::PI * 1_000.0 * f64::from(index)
                        / f64::from(sample_rate))
                    .sin()) as f32
            })
            .collect();
        let stereo: Vec<f32> = mono.iter().flat_map(|sample| [*sample, -*sample]).collect();
        let mono_result = analyze_interleaved(&mono, 1, sample_rate, AnalysisKind::Loudness)
            .loudness
            .unwrap();
        let stereo_result = analyze_interleaved(&stereo, 2, sample_rate, AnalysisKind::Loudness)
            .loudness
            .unwrap();
        assert!(
            (stereo_result.integrated_lufs.unwrap()
                - mono_result.integrated_lufs.unwrap()
                - 3.0103)
                .abs()
                < 0.05
        );
        assert!(
            stereo_result.true_peak_dbtp > -23.0,
            "{}",
            stereo_result.true_peak_dbtp
        );
        assert!((stereo_result.true_peak_dbtp - mono_result.true_peak_dbtp).abs() < 0.01);
    }

    #[test]
    fn stereo_diagnostics_do_not_call_antiphase_audio_silence() {
        let mono = vec![0.1_f32; 10_000];
        let stereo: Vec<f32> = mono.iter().flat_map(|sample| [*sample, -*sample]).collect();
        let diagnostics = analyze_interleaved(&stereo, 2, 48_000, AnalysisKind::Diagnostics)
            .diagnostics
            .unwrap();
        assert!(diagnostics.silence.is_empty());
    }

    #[test]
    fn loudness_ignores_incomplete_gating_and_short_term_windows() {
        let sample_rate = 48_000_u32;
        let samples: Vec<f32> = (0..sample_rate * 2)
            .map(|index| {
                (0.25_f64
                    * (2.0 * std::f64::consts::PI * 1_000.0 * f64::from(index)
                        / f64::from(sample_rate))
                    .sin()) as f32
            })
            .collect();
        let below_gate = analyze_interleaved(
            &samples[..sample_rate as usize * 39 / 100],
            1,
            sample_rate,
            AnalysisKind::Loudness,
        )
        .loudness
        .unwrap();
        let short = analyze_interleaved(
            &samples[..sample_rate as usize / 2],
            1,
            sample_rate,
            AnalysisKind::Loudness,
        )
        .loudness
        .unwrap();
        let medium = analyze_interleaved(&samples, 1, sample_rate, AnalysisKind::Loudness)
            .loudness
            .unwrap();
        assert!(below_gate.integrated_lufs.is_none());
        assert!(short.integrated_lufs.is_some());
        assert!(short.max_short_term_lufs.is_none());
        assert!(medium.integrated_lufs.is_some());
        assert!(medium.max_short_term_lufs.is_none());
    }

    #[test]
    fn full_analysis_matches_pre_streaming_memory_reference_fixtures() {
        let rate = 48_000_u32;
        let silence = vec![0.0_f32; rate as usize * 2 * 4];
        let sine = (0..rate as usize * 4)
            .flat_map(|frame| {
                let phase = std::f64::consts::TAU * 440.0 * frame as f64 / f64::from(rate);
                [(0.35 * phase.sin()) as f32, (0.21 * phase.sin()) as f32]
            })
            .collect::<Vec<_>>();
        let short = sine[..rate as usize / 4 * 2].to_vec();
        let burst = (0..rate as usize * 5)
            .flat_map(|frame| {
                let phase = std::f64::consts::TAU * 997.0 * frame as f64 / f64::from(rate);
                let active = (rate as usize..rate as usize * 2).contains(&frame)
                    || (rate as usize * 3..rate as usize * 4).contains(&frame);
                let left = if active {
                    (0.6 * phase.sin()) as f32
                } else {
                    0.0
                };
                let right = if active {
                    (0.4 * phase.sin()) as f32
                } else {
                    0.0
                };
                [left, right]
            })
            .collect::<Vec<_>>();

        let silent = analyze_interleaved(&silence, 2, rate, AnalysisKind::Full);
        assert_eq!(silent.loudness.as_ref().unwrap().integrated_lufs, None);
        assert_eq!(silent.loudness.as_ref().unwrap().max_short_term_lufs, None);
        assert_eq!(
            silent.diagnostics.as_ref().unwrap().silence[0],
            FrameRange {
                start_frame: 0,
                end_frame: 192_000
            }
        );
        let sine = analyze_interleaved(&sine, 2, rate, AnalysisKind::Full);
        assert_close(
            sine.loudness.as_ref().unwrap().integrated_lufs.unwrap(),
            -11.476_424_687_307_02,
            1.0e-9,
        );
        assert_close(
            sine.loudness.as_ref().unwrap().max_short_term_lufs.unwrap(),
            -11.476_378_764_095_625,
            1.0e-9,
        );
        assert_close(
            sine.loudness.as_ref().unwrap().true_peak_dbtp,
            -9.111_296_711_558_34,
            1.0e-9,
        );
        assert_close(
            sine.spectrum.as_ref().unwrap().centroid_hz,
            440.115_225_840_070_37,
            1.0e-9,
        );
        let short = analyze_interleaved(&short, 2, rate, AnalysisKind::Full);
        assert_eq!(short.loudness.as_ref().unwrap().integrated_lufs, None);
        assert_eq!(short.loudness.as_ref().unwrap().max_short_term_lufs, None);
        assert_close(
            short.spectrum.as_ref().unwrap().bands.low_mid_db,
            -13.803_863_819_267_256,
            1.0e-9,
        );
        let burst = analyze_interleaved(&burst, 2, rate, AnalysisKind::Full);
        assert_close(
            burst.loudness.as_ref().unwrap().integrated_lufs.unwrap(),
            -6.989_735_222_965_454,
            1.0e-9,
        );
        assert_close(
            burst
                .loudness
                .as_ref()
                .unwrap()
                .max_short_term_lufs
                .unwrap(),
            -7.611_237_692_410_488,
            1.0e-9,
        );
        assert_close(
            burst.spectrum.as_ref().unwrap().centroid_hz,
            1_050.372_008_010_079,
            1.0e-9,
        );
        assert_eq!(
            burst.diagnostics.as_ref().unwrap().silence,
            vec![
                FrameRange {
                    start_frame: 0,
                    end_frame: 48_001
                },
                FrameRange {
                    start_frame: 96_000,
                    end_frame: 144_001
                },
                FrameRange {
                    start_frame: 192_000,
                    end_frame: 240_000
                },
            ]
        );
    }

    fn assert_close(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual={actual}, expected={expected}"
        );
    }

    #[test]
    fn true_peak_oversampling_detects_quarter_rate_intersample_peak() {
        let samples: Vec<f64> = (0..48_000)
            .map(|index| {
                (std::f64::consts::PI * index as f64 / 2.0 + std::f64::consts::FRAC_PI_4).sin()
            })
            .collect();
        let sample_peak = samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0, f64::max);
        let true_peak = true_peak_oversampled(&samples);
        let interleaved = samples
            .iter()
            .map(|sample| *sample as f32)
            .collect::<Vec<_>>();
        let streamed_peak = true_peak_interleaved(&interleaved, 1, 0);
        assert!((streamed_peak - true_peak).abs() < 1.0e-6);
        let true_peak_db = linear_to_db(true_peak);
        assert!(
            (sample_peak - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9,
            "sample peak {sample_peak}"
        );
        assert!(
            true_peak > sample_peak,
            "true peak {true_peak}, sample peak {sample_peak}"
        );
        // FFmpeg ebur128=peak=true reports +0.6 dBFS for this 16-bit fixture.
        // Allow the sub-0.7 dB under-read bound of a 4x oversampled estimate.
        assert!((0.6 - true_peak_db).abs() < 0.7, "{true_peak_db} dBTP");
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
    fn pitch_stretch_rejects_cancellation_before_starting() {
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            pitch_shift_and_stretch_interleaved_cancellable(
                &[0.25; 64],
                1,
                12.0,
                1.5,
                WsolaQuality::High,
                || cancelled.load(Ordering::Acquire),
            ),
            Err(DspCancelled),
        );
    }

    #[test]
    fn pitch_stretch_cancels_before_sinc_finishes() {
        let (sinc_blocks, grains) = pitch_stretch_cancel_after_five_polls(12.0);
        assert!(
            (1..=5).contains(&sinc_blocks),
            "processed {sinc_blocks} sinc blocks"
        );
        assert_eq!(grains, 0, "cancelled sinc must not reach WSOLA");
    }

    #[test]
    fn pitch_stretch_cancels_before_wsola_grains_finish() {
        let (sinc_blocks, grains) = pitch_stretch_cancel_after_five_polls(0.0);
        assert_eq!(sinc_blocks, 0, "stretch-only input skips sinc");
        assert!((1..=5).contains(&grains), "processed {grains} WSOLA grains");
    }

    fn pitch_stretch_cancel_after_five_polls(semitones: f64) -> (usize, usize) {
        const FRAMES: usize = 48_000 * 30;
        const STOP_AT_POLL: usize = 5;
        let pcm: Vec<f32> = (0..FRAMES)
            .map(|frame| (frame % 127) as f32 / 127.0 - 0.5)
            .collect();
        TEST_SINC_BLOCKS.with(|blocks| blocks.set(0));
        TEST_WSOLA_GRAINS.with(|grains| grains.set(0));
        // Synchronize the stop request with processing instead of sleeping.
        let cancelled = AtomicBool::new(false);
        let mut polls = 0;
        let result = std::thread::scope(|scope| {
            let (request, ready) = std::sync::mpsc::channel();
            let (confirm, confirmed) = std::sync::mpsc::channel();
            let flag = &cancelled;
            let worker = scope.spawn(move || {
                if ready.recv().is_ok() {
                    flag.store(true, Ordering::Release);
                    confirm.send(()).unwrap();
                }
            });
            let result = pitch_shift_and_stretch_interleaved_cancellable(
                &pcm,
                1,
                semitones,
                1.5,
                WsolaQuality::High,
                || {
                    polls += 1;
                    if polls == STOP_AT_POLL {
                        request.send(()).unwrap();
                        confirmed.recv().unwrap();
                    }
                    cancelled.load(Ordering::Acquire)
                },
            );
            drop(request);
            worker.join().unwrap();
            result
        });
        assert_eq!(polls, STOP_AT_POLL, "pitch={semitones}");
        assert!(matches!(result, Err(DspCancelled)), "pitch={semitones}");
        (
            TEST_SINC_BLOCKS.with(|n| n.get()),
            TEST_WSOLA_GRAINS.with(|n| n.get()),
        )
    }

    /// The transform as it was before cancellation checkpoints were added.
    ///
    /// The three functions that gained checkpoints are kept verbatim; the helpers they call were
    /// not changed and are shared. `sin`, `cos` and `powf` come from the platform math library,
    /// so a fixed hash of these outputs would differ between operating systems, while this
    /// reference uses the same library as the code under test and must match bit for bit.
    mod pre_cancellation_reference {
        use super::super::{
            WsolaQuality, add_wsola_grain, best_wsola_candidate, resize_interleaved,
        };

        pub(super) fn wsola_stretch_interleaved(
            input: &[f32],
            channels: usize,
            duration_factor: f64,
            quality: WsolaQuality,
        ) -> Vec<f32> {
            if channels == 0
                || input.is_empty()
                || !duration_factor.is_finite()
                || duration_factor <= 0.0
            {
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

        pub(super) fn pitch_shift_and_stretch_interleaved(
            input: &[f32],
            channels: usize,
            semitones: f64,
            duration_factor: f64,
            quality: WsolaQuality,
        ) -> Vec<f32> {
            if channels == 0 || input.is_empty() || !semitones.is_finite() {
                return Vec::new();
            }
            if !duration_factor.is_finite() || duration_factor <= 0.0 {
                return Vec::new();
            }
            let ratio = 2.0_f64.powf(semitones / 12.0);
            let input_frames = input.len() / channels;
            if input_frames == 0 {
                return Vec::new();
            }
            let target_frames = ((input_frames as f64 * duration_factor).round() as usize).max(1);
            if semitones.abs() < 1.0e-9 {
                return wsola_stretch_interleaved(input, channels, duration_factor, quality);
            }
            let pitched_frames = ((input_frames as f64 / ratio).round() as usize).max(1);
            let resampled = sinc_resample_interleaved(input, channels, pitched_frames);
            let stretched = wsola_stretch_interleaved(
                &resampled,
                channels,
                target_frames as f64 / pitched_frames as f64,
                quality,
            );
            resize_interleaved(stretched, channels, target_frames)
        }

        fn sinc_resample_interleaved(
            input: &[f32],
            channels: usize,
            output_frames: usize,
        ) -> Vec<f32> {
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
    }

    fn pitch_stretch_fixture(frames: usize, channels: usize) -> Vec<f32> {
        (0..frames * channels)
            .map(|i| ((i * 7919) % 251) as f32 / 251.0 - 0.5 + ((i % 13) as f32) * 0.01)
            .collect()
    }

    fn sample_bits_fnv1a(samples: &[f32]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for sample in samples {
            for byte in sample.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash
    }

    fn pitch_stretch_both_apis(
        pcm: &[f32],
        channels: usize,
        semitones: f64,
        factor: f64,
        quality: WsolaQuality,
    ) -> [Vec<f32>; 2] {
        [
            pitch_shift_and_stretch_interleaved(pcm, channels, semitones, factor, quality),
            pitch_shift_and_stretch_interleaved_cancellable(
                pcm,
                channels,
                semitones,
                factor,
                quality,
                || false,
            )
            .unwrap(),
        ]
    }

    #[test]
    fn pitch_stretch_matches_pre_cancellation_reference_bits() {
        for (frames, channels) in [(8, 1), (31, 2), (33, 1), (700, 2), (16_384, 2), (48_000, 1)] {
            let pcm = pitch_stretch_fixture(frames, channels);
            for quality in [WsolaQuality::Realtime, WsolaQuality::High] {
                for (semitones, factor) in [
                    (0.0, 1.0),
                    (-0.0, 0.75),
                    (0.0, 2.0),
                    (12.0, 1.0),
                    (12.0, 0.5),
                    (-7.0, 1.25),
                    (-12.0, 1.0),
                    (0.37, 1.5),
                    (-24.0, 3.0),
                ] {
                    let expected = pre_cancellation_reference::pitch_shift_and_stretch_interleaved(
                        &pcm, channels, semitones, factor, quality,
                    );
                    assert!(!expected.is_empty());
                    for actual in
                        pitch_stretch_both_apis(&pcm, channels, semitones, factor, quality)
                    {
                        assert!(
                            actual
                                .iter()
                                .map(|sample| sample.to_bits())
                                .eq(expected.iter().map(|sample| sample.to_bits())),
                            "frames={frames} channels={channels} quality={quality:?} \
                             semitones={semitones} factor={factor}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn pitch_stretch_copy_paths_match_hashes_recorded_before_cancellation() {
        // FNV-1a over the output sample bits, computed with the implementation that preceded the
        // cancellable API. Only inputs that bypass sinc and WSOLA are pinned: those paths copy
        // and zero-fill samples without calling the platform math library, so the values hold on
        // every operating system.
        for (frames, channels, factor, expected_samples, expected_hash) in [
            (8, 1, 1.0, 8, 0x57d6_620f_7f0d_4aca_u64),
            (8, 1, 0.75, 6, 0xa4c9_532f_7530_b6cc),
            (8, 1, 2.0, 16, 0xf037_6f28_0a81_2fca),
            (31, 2, 1.0, 62, 0xae03_4529_ffd3_226e),
            (31, 2, 0.75, 46, 0x776e_4392_bf66_52c1),
            (31, 2, 2.0, 124, 0x663b_a09b_1197_78ae),
            (16_384, 2, 1.0, 32_768, 0xdec9_a1b3_dcd0_2312),
        ] {
            let pcm = pitch_stretch_fixture(frames, channels);
            for semitones in [0.0, -0.0, 1.0e-10, -1.0e-10] {
                for quality in [WsolaQuality::Realtime, WsolaQuality::High] {
                    for actual in
                        pitch_stretch_both_apis(&pcm, channels, semitones, factor, quality)
                    {
                        assert_eq!(
                            (actual.len(), sample_bits_fnv1a(&actual)),
                            (expected_samples, expected_hash),
                            "frames={frames} channels={channels} quality={quality:?} \
                             semitones={semitones} factor={factor}"
                        );
                    }
                }
            }
        }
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
    fn pitch_shift_and_stretch_sets_pitch_and_target_duration_in_one_pass() {
        let sample_rate = 48_000_u32;
        let input: Vec<f32> = (0..sample_rate)
            .map(|frame| {
                (std::f64::consts::TAU * 440.0 * f64::from(frame) / f64::from(sample_rate)).sin()
                    as f32
            })
            .collect();
        let output = pitch_shift_and_stretch_interleaved(&input, 1, 12.0, 2.0, WsolaQuality::High);
        assert_eq!(output.len(), 2 * input.len());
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
