//! Built-in synthetic drum instrument.
//!
//! Each pad owns exactly one monophonic voice rendered from oscillators and a
//! per-voice deterministic noise source, so the whole instrument is
//! allocation-free and reproduces bit-exact renders across runs. Pads are
//! one-shot: a MIDI note-off never shortens a hit, and a re-trigger restarts
//! the voice from the top.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::{ParameterMetadata, StereoProcessor, flush_denormal};

/// Number of fixed drum pads provided by the built-in drum synthesizer.
pub const DRUM_PAD_COUNT: usize = 8;

/// Time constant of the amplitude decay forced on a pad that its choke group
/// silences.
///
/// This is a time constant, not a total: the voice reaches silence in about
/// eleven times this figure. Seventeen milliseconds reads as a cut-off hat
/// while still being slow enough not to click.
const DRUM_CHOKE_MS: f64 = 1.5;

/// Base noise seed. Every pad offsets it so no two pads share a sequence.
const DRUM_NOISE_SEED: u32 = 0x9E37_79B9;

/// Amplitude below which a decaying voice is considered finished.
const DRUM_SILENCE_LEVEL: f64 = 1.0e-5;

/// Decay value at which a sampled pad plays its sample whole.
///
/// This is the top of the `decay_ms` range. Turning the knob fully up to mean
/// "all of it" is the idiom every hardware sampler uses, and it keeps one knob
/// meaningful whether the pad synthesizes or plays a sample.
pub const DRUM_DECAY_FULL_MS: f64 = 2_000.0;

/// Corner frequency of the tilt filter the `tone` knob drives on a sampled pad.
const DRUM_TILT_HZ: f64 = 800.0;

/// Maximum boost or cut the tilt filter applies at either end of `tone`.
const DRUM_TILT_RANGE_DB: f64 = 12.0;

/// One resident sample a pad plays instead of synthesizing.
///
/// Built on the non-RT side and shared immutably, so a compiled graph can hold
/// it while the audio callback reads it without allocating or locking.
#[derive(Clone, Debug)]
pub struct PadSample {
    frames: Arc<[f32]>,
    channels: u16,
    sample_rate: u32,
}

impl PadSample {
    /// Wraps interleaved samples, rejecting a layout no pad could read.
    pub fn new(frames: Arc<[f32]>, channels: u16, sample_rate: u32) -> Option<Self> {
        if channels == 0
            || sample_rate == 0
            || frames.is_empty()
            || !frames.len().is_multiple_of(usize::from(channels))
        {
            return None;
        }
        Some(Self {
            frames,
            channels,
            sample_rate,
        })
    }

    /// Returns the number of sample frames.
    pub fn frame_count(&self) -> usize {
        self.frames.len() / usize::from(self.channels)
    }

    /// Returns the rate the sample was recorded at, which a player folds into
    /// its own playback step rather than resampling the buffer.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Reads one interpolated stereo frame at a fractional position.
    pub(crate) fn read(&self, position: f64) -> (f64, f64) {
        self.read_at(position, false)
    }

    /// Reads as [`Self::read`], but interpolating the last frame towards the
    /// first rather than towards itself.
    ///
    /// A looping voice wraps to the start of the buffer, so that is where its
    /// final frame's neighbour is; clamping instead leaves a step at the seam
    /// which is heard as a click once per loop.
    pub(crate) fn read_looped(&self, position: f64) -> (f64, f64) {
        self.read_at(position, true)
    }

    fn read_at(&self, position: f64, wrap: bool) -> (f64, f64) {
        let channels = usize::from(self.channels);
        let count = self.frame_count();
        let base = position.floor();
        let index = base as usize;
        if index >= count {
            return (0.0, 0.0);
        }
        let next = if wrap {
            (index + 1) % count
        } else {
            (index + 1).min(count - 1)
        };
        let fraction = position - base;
        let read = |channel: usize| {
            let first = f64::from(self.frames[index * channels + channel]);
            let second = f64::from(self.frames[next * channels + channel]);
            first + (second - first) * fraction
        };
        let left = read(0);
        let right = if channels > 1 { read(1) } else { left };
        (left, right)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PadKind {
    Kick,
    Snare,
    Clap,
    Hat,
    Tom,
}

impl PadKind {
    /// Time constant of the pitch envelope that gives each pad its attack.
    const fn pitch_decay_ms(self) -> f64 {
        match self {
            Self::Kick => 45.0,
            Self::Snare => 20.0,
            Self::Tom => 70.0,
            Self::Clap | Self::Hat => 30.0,
        }
    }
}

/// Fixed character of one pad. Only the five exposed parameters vary at runtime.
struct PadSpec {
    /// Parameter-id prefix, also the pad's stable identity in the UI.
    id: &'static str,
    kind: PadKind,
    /// General MIDI drum note that triggers this pad.
    note: u8,
    /// Oscillator fundamental, or filter centre for the noise-only pads.
    base_hz: f64,
    /// Pads sharing a non-zero group silence one another.
    choke_group: u8,
    decay_ms: f64,
    tone: f64,
    gain_db: f64,
    pan: f64,
}

/// General MIDI note assignments, in kit order rather than note order.
const DRUM_PADS: [PadSpec; DRUM_PAD_COUNT] = [
    PadSpec {
        id: "kick",
        kind: PadKind::Kick,
        note: 36,
        base_hz: 50.0,
        choke_group: 0,
        decay_ms: 420.0,
        tone: 0.5,
        gain_db: 0.0,
        pan: 0.0,
    },
    PadSpec {
        id: "snare",
        kind: PadKind::Snare,
        note: 38,
        base_hz: 190.0,
        choke_group: 0,
        decay_ms: 260.0,
        tone: 0.6,
        gain_db: -1.0,
        pan: 0.0,
    },
    PadSpec {
        id: "clap",
        kind: PadKind::Clap,
        note: 39,
        base_hz: 1_200.0,
        choke_group: 0,
        decay_ms: 320.0,
        tone: 0.5,
        gain_db: -4.0,
        pan: -0.15,
    },
    PadSpec {
        id: "closed_hat",
        kind: PadKind::Hat,
        note: 42,
        base_hz: 8_000.0,
        choke_group: 1,
        decay_ms: 70.0,
        tone: 0.6,
        gain_db: -8.0,
        pan: 0.2,
    },
    PadSpec {
        id: "open_hat",
        kind: PadKind::Hat,
        note: 46,
        base_hz: 8_000.0,
        choke_group: 1,
        decay_ms: 420.0,
        tone: 0.6,
        gain_db: -9.0,
        pan: 0.2,
    },
    PadSpec {
        id: "low_tom",
        kind: PadKind::Tom,
        note: 41,
        base_hz: 100.0,
        choke_group: 0,
        decay_ms: 420.0,
        tone: 0.2,
        gain_db: -3.0,
        pan: -0.3,
    },
    PadSpec {
        id: "mid_tom",
        kind: PadKind::Tom,
        note: 45,
        base_hz: 145.0,
        choke_group: 0,
        decay_ms: 380.0,
        tone: 0.2,
        gain_db: -3.0,
        pan: 0.0,
    },
    PadSpec {
        id: "high_tom",
        kind: PadKind::Tom,
        note: 48,
        base_hz: 210.0,
        choke_group: 0,
        decay_ms: 340.0,
        tone: 0.2,
        gain_db: -3.0,
        pan: 0.3,
    },
];

macro_rules! pad_switch {
    ($id:literal, $name:literal, $description:literal) => {
        ParameterMetadata {
            id: $id,
            name: $name,
            unit: "boolean",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            description: $description,
        }
    };
}

/// Stable built-in drum synthesizer parameter metadata.
///
/// Every pad exposes the same controls under its own id prefix, so
/// `kick_tune` and `open_hat_tune` mean the same thing on their own pad.
pub const DRUM_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "gain_db",
        name: "Master Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: -6.0,
        description: "Sets the level of the whole drum kit.",
    },
    ParameterMetadata {
        id: "kick_tune",
        name: "Kick Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the kick fundamental up or down in semitones.",
    },
    ParameterMetadata {
        id: "kick_decay_ms",
        name: "Kick Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[0].decay_ms,
        description: "Sets how long the kick rings before it fades to silence.",
    },
    ParameterMetadata {
        id: "kick_tone",
        name: "Kick Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[0].tone,
        description: "Adds beater click on top of the kick body.",
    },
    ParameterMetadata {
        id: "kick_gain_db",
        name: "Kick Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[0].gain_db,
        description: "Sets the kick level within the kit.",
    },
    ParameterMetadata {
        id: "kick_pan",
        name: "Kick Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[0].pan,
        description: "Places the kick in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "snare_tune",
        name: "Snare Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the tuned snare body up or down in semitones.",
    },
    ParameterMetadata {
        id: "snare_decay_ms",
        name: "Snare Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[1].decay_ms,
        description: "Sets how long the snare rattle sustains.",
    },
    ParameterMetadata {
        id: "snare_tone",
        name: "Snare Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[1].tone,
        description: "Balances the tuned drum body against the noise rattle.",
    },
    ParameterMetadata {
        id: "snare_gain_db",
        name: "Snare Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[1].gain_db,
        description: "Sets the snare level within the kit.",
    },
    ParameterMetadata {
        id: "snare_pan",
        name: "Snare Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[1].pan,
        description: "Places the snare in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "clap_tune",
        name: "Clap Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the clap's filtered noise band up or down.",
    },
    ParameterMetadata {
        id: "clap_decay_ms",
        name: "Clap Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[2].decay_ms,
        description: "Sets how long the clap tail sustains after its bursts.",
    },
    ParameterMetadata {
        id: "clap_tone",
        name: "Clap Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[2].tone,
        description: "Brightens the clap by opening its noise band.",
    },
    ParameterMetadata {
        id: "clap_gain_db",
        name: "Clap Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[2].gain_db,
        description: "Sets the clap level within the kit.",
    },
    ParameterMetadata {
        id: "clap_pan",
        name: "Clap Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[2].pan,
        description: "Places the clap in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "closed_hat_tune",
        name: "Closed Hat Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the closed hat's noise band up or down.",
    },
    ParameterMetadata {
        id: "closed_hat_decay_ms",
        name: "Closed Hat Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[3].decay_ms,
        description: "Sets how tight the closed hat is.",
    },
    ParameterMetadata {
        id: "closed_hat_tone",
        name: "Closed Hat Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[3].tone,
        description: "Brightens the closed hat by raising its filter.",
    },
    ParameterMetadata {
        id: "closed_hat_gain_db",
        name: "Closed Hat Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[3].gain_db,
        description: "Sets the closed hat level within the kit.",
    },
    ParameterMetadata {
        id: "closed_hat_pan",
        name: "Closed Hat Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[3].pan,
        description: "Places the closed hat in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "open_hat_tune",
        name: "Open Hat Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the open hat's noise band up or down.",
    },
    ParameterMetadata {
        id: "open_hat_decay_ms",
        name: "Open Hat Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[4].decay_ms,
        description: "Sets how long the open hat sustains before a closed hat cuts it.",
    },
    ParameterMetadata {
        id: "open_hat_tone",
        name: "Open Hat Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[4].tone,
        description: "Brightens the open hat by raising its filter.",
    },
    ParameterMetadata {
        id: "open_hat_gain_db",
        name: "Open Hat Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[4].gain_db,
        description: "Sets the open hat level within the kit.",
    },
    ParameterMetadata {
        id: "open_hat_pan",
        name: "Open Hat Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[4].pan,
        description: "Places the open hat in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "low_tom_tune",
        name: "Low Tom Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the low tom up or down in semitones.",
    },
    ParameterMetadata {
        id: "low_tom_decay_ms",
        name: "Low Tom Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[5].decay_ms,
        description: "Sets how long the low tom rings.",
    },
    ParameterMetadata {
        id: "low_tom_tone",
        name: "Low Tom Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[5].tone,
        description: "Adds stick noise to the low tom attack.",
    },
    ParameterMetadata {
        id: "low_tom_gain_db",
        name: "Low Tom Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[5].gain_db,
        description: "Sets the low tom level within the kit.",
    },
    ParameterMetadata {
        id: "low_tom_pan",
        name: "Low Tom Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[5].pan,
        description: "Places the low tom in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "mid_tom_tune",
        name: "Mid Tom Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the mid tom up or down in semitones.",
    },
    ParameterMetadata {
        id: "mid_tom_decay_ms",
        name: "Mid Tom Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[6].decay_ms,
        description: "Sets how long the mid tom rings.",
    },
    ParameterMetadata {
        id: "mid_tom_tone",
        name: "Mid Tom Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[6].tone,
        description: "Adds stick noise to the mid tom attack.",
    },
    ParameterMetadata {
        id: "mid_tom_gain_db",
        name: "Mid Tom Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[6].gain_db,
        description: "Sets the mid tom level within the kit.",
    },
    ParameterMetadata {
        id: "mid_tom_pan",
        name: "Mid Tom Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[6].pan,
        description: "Places the mid tom in the stereo field, where -1 is left.",
    },
    ParameterMetadata {
        id: "high_tom_tune",
        name: "High Tom Tune",
        unit: "semitones",
        min: -24.0,
        max: 24.0,
        default: 0.0,
        description: "Shifts the high tom up or down in semitones.",
    },
    ParameterMetadata {
        id: "high_tom_decay_ms",
        name: "High Tom Decay",
        unit: "ms",
        min: 10.0,
        max: 2_000.0,
        default: DRUM_PADS[7].decay_ms,
        description: "Sets how long the high tom rings.",
    },
    ParameterMetadata {
        id: "high_tom_tone",
        name: "High Tom Tone",
        unit: "normalized",
        min: 0.0,
        max: 1.0,
        default: DRUM_PADS[7].tone,
        description: "Adds stick noise to the high tom attack.",
    },
    ParameterMetadata {
        id: "high_tom_gain_db",
        name: "High Tom Gain",
        unit: "dB",
        min: -60.0,
        max: 12.0,
        default: DRUM_PADS[7].gain_db,
        description: "Sets the high tom level within the kit.",
    },
    ParameterMetadata {
        id: "high_tom_pan",
        name: "High Tom Pan",
        unit: "normalized",
        min: -1.0,
        max: 1.0,
        default: DRUM_PADS[7].pan,
        description: "Places the high tom in the stereo field, where -1 is left.",
    },
    pad_switch!("kick_mute", "Kick Mute", "Silences this pad."),
    pad_switch!(
        "kick_solo",
        "Kick Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("snare_mute", "Snare Mute", "Silences this pad."),
    pad_switch!(
        "snare_solo",
        "Snare Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("clap_mute", "Clap Mute", "Silences this pad."),
    pad_switch!(
        "clap_solo",
        "Clap Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("closed_hat_mute", "Closed Hat Mute", "Silences this pad."),
    pad_switch!(
        "closed_hat_solo",
        "Closed Hat Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("open_hat_mute", "Open Hat Mute", "Silences this pad."),
    pad_switch!(
        "open_hat_solo",
        "Open Hat Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("low_tom_mute", "Low Tom Mute", "Silences this pad."),
    pad_switch!(
        "low_tom_solo",
        "Low Tom Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("mid_tom_mute", "Mid Tom Mute", "Silences this pad."),
    pad_switch!(
        "mid_tom_solo",
        "Mid Tom Solo",
        "Isolates this pad within the kit."
    ),
    pad_switch!("high_tom_mute", "High Tom Mute", "Silences this pad."),
    pad_switch!(
        "high_tom_solo",
        "High Tom Solo",
        "Isolates this pad within the kit."
    ),
];

/// Returns the parameter-id prefix of one pad, in slot order.
///
/// Callers that assign a sample to a pad need this to address that pad's other
/// parameters in the same batch.
pub fn drum_pad_parameter_prefix(slot: usize) -> Option<&'static str> {
    DRUM_PADS.get(slot).map(|pad| pad.id)
}

/// Returns one pad parameter's documented default, by full parameter id.
pub fn drum_parameter_default(id: &str) -> Option<f64> {
    DRUM_PARAMETERS
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.default)
}

/// Returns the General MIDI note that triggers one pad, in slot order.
pub fn drum_pad_note(slot: usize) -> Option<u8> {
    DRUM_PADS.get(slot).map(|pad| pad.note)
}

struct DrumVoice {
    active: AtomicBool,
    choked: AtomicBool,
    velocity: AtomicU64,
    amplitude: AtomicU64,
    pitch_env: AtomicU64,
    phase: AtomicU64,
    aux_phase: AtomicU64,
    elapsed: AtomicU32,
    noise: AtomicU32,
    filter_band: AtomicU64,
    filter_low: AtomicU64,
    /// Right-channel tilt state, used only while the pad plays a sample.
    filter_right: AtomicU64,
    /// Fractional read position in the pad's sample, in sample frames.
    position: AtomicU64,
}

impl DrumVoice {
    fn new(seed: u32) -> Self {
        Self {
            active: AtomicBool::new(false),
            choked: AtomicBool::new(false),
            velocity: AtomicU64::new(0.0_f64.to_bits()),
            amplitude: AtomicU64::new(0.0_f64.to_bits()),
            pitch_env: AtomicU64::new(0.0_f64.to_bits()),
            phase: AtomicU64::new(0.0_f64.to_bits()),
            aux_phase: AtomicU64::new(0.0_f64.to_bits()),
            elapsed: AtomicU32::new(0),
            noise: AtomicU32::new(seed),
            filter_band: AtomicU64::new(0.0_f64.to_bits()),
            filter_low: AtomicU64::new(0.0_f64.to_bits()),
            filter_right: AtomicU64::new(0.0_f64.to_bits()),
            position: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    /// Restarts the voice. `active` is published last so the audio callback
    /// never observes a half-initialized hit.
    fn trigger(&self, velocity: f64, seed: u32) {
        self.velocity.store(velocity.to_bits(), Ordering::Relaxed);
        self.amplitude.store(1.0_f64.to_bits(), Ordering::Relaxed);
        self.pitch_env.store(1.0_f64.to_bits(), Ordering::Relaxed);
        self.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.aux_phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.elapsed.store(0, Ordering::Relaxed);
        // Re-seeding on every hit is what makes two identical hits render
        // identically, which the golden-render tests depend on.
        self.noise.store(seed, Ordering::Relaxed);
        self.filter_band.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_right
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.position.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.choked.store(false, Ordering::Release);
        self.active.store(true, Ordering::Release);
    }

    fn silence(&self) {
        self.active.store(false, Ordering::Release);
        self.amplitude.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.pitch_env.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.aux_phase.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_band.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_low.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_right
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.position.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.choked.store(false, Ordering::Release);
    }

    /// Returns the phase before advancing, so a fresh hit starts at `sin(0)`.
    fn advance_phase(&self, target: &AtomicU64, frequency: f64, sample_rate: f64) -> f64 {
        let delta = (frequency / sample_rate).clamp(0.0, 0.49);
        let phase = f64::from_bits(target.load(Ordering::Relaxed));
        target.store((phase + delta).fract().to_bits(), Ordering::Relaxed);
        phase
    }

    fn advance_aux_phase(&self, frequency: f64, sample_rate: f64) -> f64 {
        self.advance_phase(&self.aux_phase, frequency, sample_rate)
    }

    /// Advances the voice's xorshift32 noise source by one sample.
    fn next_noise(&self) -> f64 {
        let mut state = self.noise.load(Ordering::Relaxed);
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        self.noise.store(state, Ordering::Relaxed);
        f64::from(state) / f64::from(u32::MAX) * 2.0 - 1.0
    }
}

struct DrumPad {
    tune: AtomicU64,
    decay_ms: AtomicU64,
    tone: AtomicU64,
    gain_db: AtomicU64,
    pan: AtomicU64,
    mute: AtomicU64,
    solo: AtomicU64,
    peak: AtomicU32,
    /// Assigned before the graph is published and immutable afterwards.
    sample: Option<PadSample>,
    voice: DrumVoice,
}

impl DrumPad {
    fn new(spec: &PadSpec, seed: u32, sample: Option<PadSample>) -> Self {
        Self {
            sample,
            tune: AtomicU64::new(0.0_f64.to_bits()),
            decay_ms: AtomicU64::new(spec.decay_ms.to_bits()),
            tone: AtomicU64::new(spec.tone.to_bits()),
            gain_db: AtomicU64::new(spec.gain_db.to_bits()),
            pan: AtomicU64::new(spec.pan.to_bits()),
            mute: AtomicU64::new(0),
            solo: AtomicU64::new(0),
            peak: AtomicU32::new(0),
            voice: DrumVoice::new(seed),
        }
    }

    fn audible(&self, any_solo: bool) -> bool {
        self.load(&self.mute) < 0.5 && (!any_solo || self.load(&self.solo) >= 0.5)
    }

    fn load(&self, value: &AtomicU64) -> f64 {
        f64::from_bits(value.load(Ordering::Acquire))
    }
}

/// Allocation-free, eight-pad synthetic drum instrument.
///
/// Parameters and voice history are atomic so one immutable compiled graph can
/// receive control changes while its single audio callback advances DSP state.
pub struct DrumSynth {
    sample_rate: f64,
    gain_db: AtomicU64,
    pads: [DrumPad; DRUM_PAD_COUNT],
    output_peaks: [AtomicU32; 2],
}

impl DrumSynth {
    /// Creates a silent drum kit with the documented parameter defaults.
    ///
    /// Every pad synthesizes; use [`DrumSynth::with_samples`] to give pads audio.
    pub fn new(sample_rate: u32) -> Self {
        Self::with_samples(sample_rate, std::array::from_fn(|_| None))
    }

    /// Creates a kit in which any pad given a sample plays it instead of synthesizing.
    ///
    /// A pad whose entry is `None` keeps its synthetic voice, so a kit can mix
    /// loaded samples and synthesis without the caller doing anything special.
    pub fn with_samples(sample_rate: u32, samples: [Option<PadSample>; DRUM_PAD_COUNT]) -> Self {
        let mut samples = samples.into_iter();
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            gain_db: AtomicU64::new((-6.0_f64).to_bits()),
            output_peaks: [const { AtomicU32::new(0) }; 2],
            pads: std::array::from_fn(|index| {
                DrumPad::new(&DRUM_PADS[index], pad_seed(index), samples.next().flatten())
            }),
        }
    }

    /// Returns whether one pad plays a sample rather than synthesizing.
    pub fn pad_plays_sample(&self, pad: usize) -> bool {
        self.pads.get(pad).is_some_and(|pad| pad.sample.is_some())
    }

    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if id == "gain_db" {
            if !(-60.0..=12.0).contains(&value) {
                return false;
            }
            self.gain_db.store(value.to_bits(), Ordering::Release);
            return true;
        }
        let Some((index, field)) = pad_parameter_target(id) else {
            return false;
        };
        let pad = &self.pads[index];
        let target = match field {
            "tune" if (-24.0..=24.0).contains(&value) => &pad.tune,
            "decay_ms" if (10.0..=2_000.0).contains(&value) => &pad.decay_ms,
            "tone" if (0.0..=1.0).contains(&value) => &pad.tone,
            "gain_db" if (-60.0..=12.0).contains(&value) => &pad.gain_db,
            "pan" if (-1.0..=1.0).contains(&value) => &pad.pan,
            "mute" if (0.0..=1.0).contains(&value) => &pad.mute,
            "solo" if (0.0..=1.0).contains(&value) => &pad.solo,
            _ => return false,
        };
        target.store(value.to_bits(), Ordering::Release);
        true
    }

    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        if id == "gain_db" {
            return Some(f64::from_bits(self.gain_db.load(Ordering::Acquire)));
        }
        let (index, field) = pad_parameter_target(id)?;
        let pad = &self.pads[index];
        let value = match field {
            "tune" => &pad.tune,
            "decay_ms" => &pad.decay_ms,
            "tone" => &pad.tone,
            "gain_db" => &pad.gain_db,
            "pan" => &pad.pan,
            "mute" => &pad.mute,
            "solo" => &pad.solo,
            _ => return None,
        };
        Some(pad.load(value))
    }

    fn any_solo(&self) -> bool {
        self.pads.iter().any(|pad| pad.load(&pad.solo) >= 0.5)
    }

    /// Drains post-fader pad peaks and post-master stereo peaks, as linear amplitudes.
    pub fn take_peaks(&self) -> ([f32; DRUM_PAD_COUNT], [f32; 2]) {
        let take = |peak: &AtomicU32| f32::from_bits(peak.swap(0, Ordering::Relaxed));
        (
            std::array::from_fn(|i| take(&self.pads[i].peak)),
            self.output_peaks.each_ref().map(take),
        )
    }

    /// Triggers the pad mapped to a General MIDI drum note.
    ///
    /// Notes outside the kit's map are ignored rather than voiced, so a melodic
    /// clip routed to the kit by mistake stays silent instead of rattling.
    pub fn note_on(&self, note: u8, velocity: u8) {
        if velocity == 0 {
            return;
        }
        let Some(index) = DRUM_PADS.iter().position(|pad| pad.note == note) else {
            return;
        };
        if !self.pads[index].audible(self.any_solo()) {
            return;
        }
        let group = DRUM_PADS[index].choke_group;
        if group != 0 {
            for (other, pad) in DRUM_PADS.iter().zip(self.pads.iter()) {
                if other.choke_group == group && other.note != note {
                    pad.voice.choked.store(true, Ordering::Release);
                }
            }
        }
        self.pads[index]
            .voice
            .trigger(f64::from(velocity) / 127.0, pad_seed(index));
    }

    /// Ignored: every pad is a one-shot whose length is its decay parameter.
    pub fn note_off(&self, _note: u8) {}

    /// Ignored: drum pads have no continuous pitch to bend.
    pub fn pitch_bend(&self, _value: u16) {}

    /// Ignored: the kit exposes its character through parameters, not controllers.
    pub fn control_change(&self, _controller: u8, _value: u8) {}

    /// Ignored: drum pads have no sustained stage to modulate.
    pub fn channel_pressure(&self, _value: u8) {}

    /// Clears every pad's voice history without changing parameters.
    pub fn reset(&self) {
        for pad in &self.pads {
            pad.voice.silence();
        }
        self.take_peaks();
    }

    /// Returns the number of pads still sounding.
    pub fn active_voice_count(&self) -> usize {
        self.pads
            .iter()
            .filter(|pad| pad.voice.active.load(Ordering::Acquire))
            .count()
    }

    /// Generates and adds one stereo drum frame.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let master = 10.0_f64.powf(f64::from_bits(self.gain_db.load(Ordering::Acquire)) / 20.0);
        let mut output_left = 0.0_f64;
        let mut output_right = 0.0_f64;
        let any_solo = self.any_solo();
        for (spec, pad) in DRUM_PADS.iter().zip(self.pads.iter()) {
            let voice = &pad.voice;
            if !voice.active.load(Ordering::Acquire) {
                continue;
            }
            if !pad.audible(any_solo) {
                voice.silence();
                continue;
            }
            let choked = voice.choked.load(Ordering::Relaxed);
            let decay_ms = if choked {
                DRUM_CHOKE_MS
            } else {
                pad.load(&pad.decay_ms)
            };
            let tone = pad.load(&pad.tone);
            let tune = pad.load(&pad.tune);
            // A sampled pad held at the top of the decay range plays its sample
            // whole: it ends when the sample does, not when an envelope decides.
            let hold = pad.sample.is_some() && !choked && decay_ms >= DRUM_DECAY_FULL_MS;
            let amplitude = if hold {
                1.0
            } else {
                f64::from_bits(voice.amplitude.load(Ordering::Relaxed))
                    * decay_coefficient(self.sample_rate, decay_ms)
            };
            if amplitude <= DRUM_SILENCE_LEVEL {
                voice.silence();
                continue;
            }
            voice
                .amplitude
                .store(amplitude.to_bits(), Ordering::Relaxed);
            let (left, right) = match &pad.sample {
                Some(sample) => {
                    match render_sampled_pad(sample, voice, self.sample_rate, tone, tune) {
                        Some(frame) => frame,
                        // The sample ran out, so the pad is finished wherever its
                        // amplitude envelope had got to.
                        None => {
                            voice.silence();
                            continue;
                        }
                    }
                }
                None => {
                    let pitch_env = f64::from_bits(voice.pitch_env.load(Ordering::Relaxed))
                        * decay_coefficient(self.sample_rate, spec.kind.pitch_decay_ms());
                    voice
                        .pitch_env
                        .store(pitch_env.to_bits(), Ordering::Relaxed);
                    let elapsed = voice.elapsed.fetch_add(1, Ordering::Relaxed);
                    let mono = render_pad(
                        spec,
                        voice,
                        self.sample_rate,
                        tone,
                        tune,
                        pitch_env,
                        amplitude,
                        elapsed,
                    );
                    (mono, mono)
                }
            };
            let velocity = f64::from_bits(voice.velocity.load(Ordering::Relaxed));
            let gain = 10.0_f64.powf(pad.load(&pad.gain_db) / 20.0) * velocity * amplitude;
            // Equal-power pan keeps a centred pad at the same loudness as a
            // hard-panned one, which matters when a kit is spread across the image.
            let angle = (pad.load(&pad.pan) + 1.0) * std::f64::consts::FRAC_PI_4;
            let pad_left = flush_denormal(left * gain) * angle.cos();
            let pad_right = flush_denormal(right * gain) * angle.sin();
            pad.peak.fetch_max(
                (pad_left.abs().max(pad_right.abs()) as f32).to_bits(),
                Ordering::Relaxed,
            );
            output_left += pad_left;
            output_right += pad_right;
        }
        let out_left = flush_denormal(output_left * master) as f32;
        let out_right = flush_denormal(output_right * master) as f32;
        self.output_peaks[0].fetch_max(out_left.abs().to_bits(), Ordering::Relaxed);
        self.output_peaks[1].fetch_max(out_right.abs().to_bits(), Ordering::Relaxed);
        *left += out_left;
        *right += out_right;
    }
}

impl StereoProcessor for DrumSynth {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        DRUM_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        DrumSynth::set_parameter(self, id, value)
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        DrumSynth::parameter(self, id)
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }

    fn reset(&mut self) {
        DrumSynth::reset(self);
    }
}

/// Splits `pad_id` + `_` + `field` without allocating.
fn pad_parameter_target(id: &str) -> Option<(usize, &str)> {
    DRUM_PADS.iter().enumerate().find_map(|(index, pad)| {
        id.strip_prefix(pad.id)
            .and_then(|rest| rest.strip_prefix('_'))
            .map(|field| (index, field))
    })
}

/// Derives a non-zero xorshift seed that differs per pad.
fn pad_seed(index: usize) -> u32 {
    DRUM_NOISE_SEED ^ ((index as u32).wrapping_add(1).wrapping_mul(0x85EB_CA6B)) | 1
}

fn decay_coefficient(sample_rate: f64, milliseconds: f64) -> f64 {
    (-1.0 / (sample_rate * milliseconds * 0.001)).exp()
}

/// Reads one stereo frame from a pad's sample and advances its position.
///
/// Returns `None` once the sample has been played to its end.
fn render_sampled_pad(
    sample: &PadSample,
    voice: &DrumVoice,
    sample_rate: f64,
    tone: f64,
    tune: f64,
) -> Option<(f64, f64)> {
    let position = f64::from_bits(voice.position.load(Ordering::Relaxed));
    if position >= sample.frame_count() as f64 {
        return None;
    }
    let (left, right) = sample.read(position);
    // The sample's own rate is folded in with the tune knob, so a 44.1 kHz kit
    // plays at the right pitch in a 48 kHz project without a resampling pass.
    let rate = f64::from(sample.sample_rate) / sample_rate * 2.0_f64.powf(tune / 12.0);
    voice
        .position
        .store((position + rate).to_bits(), Ordering::Relaxed);
    Some(tilt(voice, sample_rate, tone, left, right))
}

/// Applies the `tone` knob as a tilt: flat at the centre, darker below, brighter above.
fn tilt(voice: &DrumVoice, sample_rate: f64, tone: f64, left: f64, right: f64) -> (f64, f64) {
    let decibels = (tone - 0.5) * 2.0 * DRUM_TILT_RANGE_DB;
    if decibels.abs() < 1.0e-6 {
        return (left, right);
    }
    let low_gain = 10.0_f64.powf(-decibels / 20.0);
    let high_gain = 10.0_f64.powf(decibels / 20.0);
    let alpha = (1.0 - (-std::f64::consts::TAU * DRUM_TILT_HZ / sample_rate).exp()).clamp(0.0, 1.0);
    let apply = |state: &AtomicU64, input: f64| {
        let previous = f64::from_bits(state.load(Ordering::Relaxed));
        let low = flush_denormal(previous + (input - previous) * alpha);
        state.store(low.to_bits(), Ordering::Relaxed);
        low * low_gain + (input - low) * high_gain
    };
    (
        apply(&voice.filter_low, left),
        apply(&voice.filter_right, right),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_pad(
    spec: &PadSpec,
    voice: &DrumVoice,
    sample_rate: f64,
    tone: f64,
    tune: f64,
    pitch_env: f64,
    amplitude: f64,
    elapsed: u32,
) -> f64 {
    let ratio = 2.0_f64.powf(tune / 12.0);
    match spec.kind {
        PadKind::Kick => {
            let frequency = spec.base_hz * ratio * (1.0 + 5.0 * pitch_env);
            let phase = voice.advance_phase(&voice.phase, frequency, sample_rate);
            let body = (std::f64::consts::TAU * phase).sin();
            // The click rides the pitch envelope raised to a high power, so it
            // lasts a few milliseconds without needing an envelope of its own.
            let click = tone * pitch_env.powi(8) * voice.next_noise();
            ((1.0 - 0.25 * tone) * body + 0.7 * click).tanh()
        }
        PadKind::Snare => {
            let frequency = spec.base_hz * ratio * (1.0 + 0.5 * pitch_env);
            let phase = voice.advance_phase(&voice.phase, frequency, sample_rate);
            let aux = voice.advance_aux_phase(frequency * 1.62, sample_rate);
            let body = 0.6 * (std::f64::consts::TAU * phase).sin()
                + 0.4 * (std::f64::consts::TAU * aux).sin();
            let (_, band, _) = state_variable(
                voice,
                voice.next_noise(),
                sample_rate,
                1_500.0 + tone * 3_500.0,
                0.7,
            );
            // Multiplying the body by the shared amplitude a second time makes
            // the drum shell die away faster than the rattle, as a snare does.
            (1.0 - tone) * body * amplitude + tone * band * 1.4
        }
        PadKind::Clap => {
            let (_, band, _) = state_variable(
                voice,
                voice.next_noise(),
                sample_rate,
                spec.base_hz * ratio * (0.6 + tone),
                0.5,
            );
            band * clap_burst_gate(f64::from(elapsed) * 1_000.0 / sample_rate) * 1.6
        }
        PadKind::Hat => {
            let cutoff = spec.base_hz * ratio * (0.4 + 0.9 * tone);
            let (_, band, high) =
                state_variable(voice, voice.next_noise(), sample_rate, cutoff, 0.6);
            high * 0.8 + band * 0.3
        }
        PadKind::Tom => {
            let frequency = spec.base_hz * ratio * (1.0 + pitch_env);
            let phase = voice.advance_phase(&voice.phase, frequency, sample_rate);
            let body = (std::f64::consts::TAU * phase).sin();
            let stick = tone * pitch_env.powi(4) * voice.next_noise();
            (1.0 - 0.3 * tone) * body + 0.5 * stick
        }
    }
}

/// Three short bursts followed by a quieter tail: the shape that reads as hands
/// rather than as one noise hit.
fn clap_burst_gate(milliseconds: f64) -> f64 {
    if milliseconds >= 30.0 {
        return 0.7;
    }
    if milliseconds % 10.0 < 6.0 { 1.0 } else { 0.12 }
}

/// Trapezoidal-integrated state-variable filter after Simper (2013), returning
/// low-, band- and high-pass outputs from the voice's own two state words.
fn state_variable(
    voice: &DrumVoice,
    input: f64,
    sample_rate: f64,
    cutoff: f64,
    resonance: f64,
) -> (f64, f64, f64) {
    let g = (std::f64::consts::PI * cutoff.clamp(20.0, sample_rate * 0.499) / sample_rate).tan();
    let k = (2.0 - 1.9 * resonance).clamp(0.1, 2.0);
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    let a3 = g * a2;
    let ic1eq = f64::from_bits(voice.filter_band.load(Ordering::Relaxed));
    let ic2eq = f64::from_bits(voice.filter_low.load(Ordering::Relaxed));
    let v3 = input - ic2eq;
    let v1 = a1 * ic1eq + a2 * v3;
    let v2 = ic2eq + a2 * ic1eq + a3 * v3;
    voice.filter_band.store(
        flush_denormal(2.0 * v1 - ic1eq).to_bits(),
        Ordering::Relaxed,
    );
    voice.filter_low.store(
        flush_denormal(2.0 * v2 - ic2eq).to_bits(),
        Ordering::Relaxed,
    );
    (v2, v1, input - k * v1 - v2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: u32 = 48_000;

    fn render(synth: &DrumSynth, frames: usize) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|_| {
                let mut frame = [0.0_f32; 2];
                let (left, right) = frame.split_at_mut(1);
                synth.process_frame(&mut left[0], &mut right[0]);
                [frame[0], frame[1]]
            })
            .collect()
    }

    fn peak(frames: &[[f32; 2]]) -> f32 {
        frames
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn drum_mute_and_solo_gate_only_their_kit() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        assert!(synth.set_parameter("kick_mute", 1.0));
        synth.note_on(36, 127);
        assert_eq!(peak(&render(&synth, 128)), 0.0);
        assert!(synth.set_parameter("snare_solo", 1.0));
        assert!(synth.set_parameter("kick_mute", 0.0));
        synth.note_on(36, 127);
        assert_eq!(peak(&render(&synth, 128)), 0.0);
        synth.note_on(38, 127);
        assert!(peak(&render(&synth, 128)) > 0.0);
        assert!(synth.set_parameter("snare_mute", 1.0));
        assert_eq!(peak(&render(&synth, 128)), 0.0);
    }

    #[test]
    fn drum_peaks_match_the_rendered_pad_and_stereo_output_and_drain() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        assert!(synth.set_parameter("gain_db", 0.0));
        assert!(synth.set_parameter("kick_pan", -1.0));
        synth.note_on(36, 127);
        let frames = render(&synth, 128);
        let expected = peak(&frames);
        let (pads, stereo) = synth.take_peaks();
        assert!(expected > 0.0);
        assert_eq!(pads[0], expected);
        assert_eq!(pads[1..], [0.0; 7]);
        assert_eq!(stereo, [expected, 0.0]);
        assert_eq!(synth.take_peaks(), ([0.0; DRUM_PAD_COUNT], [0.0; 2]));
    }

    #[test]
    fn drum_parameters_cover_every_pad_exactly_once() {
        assert_eq!(DRUM_PARAMETERS.len(), 1 + DRUM_PAD_COUNT * 7);
        let mut ids: Vec<&str> = DRUM_PARAMETERS.iter().map(|entry| entry.id).collect();
        ids.sort_unstable();
        let unique = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), unique, "parameter ids must be unique");

        let mut notes: Vec<u8> = DRUM_PADS.iter().map(|pad| pad.note).collect();
        notes.sort_unstable();
        let unique = notes.len();
        notes.dedup();
        assert_eq!(notes.len(), unique, "two pads must not share a MIDI note");

        for pad in &DRUM_PADS {
            for field in ["tune", "decay_ms", "tone", "gain_db", "pan", "mute", "solo"] {
                let id = format!("{}_{field}", pad.id);
                assert!(
                    DRUM_PARAMETERS.iter().any(|entry| entry.id == id),
                    "{id} has no metadata entry"
                );
            }
        }
    }

    #[test]
    fn drum_parameters_report_their_documented_defaults_and_reject_out_of_range_values() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        for entry in DRUM_PARAMETERS {
            assert_eq!(
                synth.parameter(entry.id),
                Some(entry.default),
                "{} default",
                entry.id
            );
            assert!(synth.set_parameter(entry.id, entry.min), "{} min", entry.id);
            assert_eq!(synth.parameter(entry.id), Some(entry.min));
            assert!(synth.set_parameter(entry.id, entry.max), "{} max", entry.id);
            assert_eq!(synth.parameter(entry.id), Some(entry.max));
            assert!(!synth.set_parameter(entry.id, entry.min - 1.0));
            assert!(!synth.set_parameter(entry.id, entry.max + 1.0));
            assert!(!synth.set_parameter(entry.id, f64::NAN));
            assert_eq!(synth.parameter(entry.id), Some(entry.max));
        }
        assert!(!synth.set_parameter("kick_missing", 0.0));
        assert_eq!(synth.parameter("kick_missing"), None);
        assert_eq!(synth.parameter("cowbell_tune"), None);
    }

    #[test]
    fn mapped_notes_sound_and_unmapped_notes_stay_silent() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        for pad in &DRUM_PADS {
            synth.reset();
            synth.note_on(pad.note, 100);
            let frames = render(&synth, 2_048);
            assert!(peak(&frames) > 1.0e-3, "pad {} produced no audio", pad.id);
        }

        synth.reset();
        synth.note_on(60, 100);
        synth.note_on(36, 0);
        assert_eq!(synth.active_voice_count(), 0);
        assert_eq!(peak(&render(&synth, 512)), 0.0);
    }

    #[test]
    fn pads_are_one_shots_that_ignore_note_off() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        synth.note_on(36, 127);
        render(&synth, 16);
        synth.note_off(36);
        // The kick's 420 ms default decay must survive a note-off 16 samples in.
        let tail = render(&synth, SAMPLE_RATE as usize / 10);
        assert!(peak(&tail[tail.len() - 256..]) > 1.0e-3);
        assert_eq!(synth.active_voice_count(), 1);
    }

    #[test]
    fn a_closed_hat_chokes_a_ringing_open_hat() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        synth.note_on(46, 110);
        render(&synth, 480);
        assert!(synth.pads[4].voice.active.load(Ordering::Acquire));

        synth.note_on(42, 110);
        // The forced decay reaches silence in about 17 ms.
        render(&synth, SAMPLE_RATE as usize * 40 / 1_000);
        assert!(
            !synth.pads[4].voice.active.load(Ordering::Acquire),
            "the open hat should have been choked"
        );
        assert!(
            synth.pads[3].voice.active.load(Ordering::Acquire),
            "the closed hat should not choke itself"
        );
    }

    #[test]
    fn identical_hits_render_bit_exactly() {
        let first = DrumSynth::new(SAMPLE_RATE);
        let second = DrumSynth::new(SAMPLE_RATE);
        for synth in [&first, &second] {
            synth.note_on(36, 100);
            synth.note_on(42, 80);
        }
        assert_eq!(render(&first, 4_096), render(&second, 4_096));

        // A re-trigger must reproduce the first hit rather than continue a
        // running noise sequence, so renders of the same clip stay comparable.
        let repeated = DrumSynth::new(SAMPLE_RATE);
        repeated.note_on(38, 100);
        let opening = render(&repeated, 1_024);
        render(&repeated, 8_192);
        repeated.note_on(38, 100);
        assert_eq!(render(&repeated, 1_024), opening);
    }

    #[test]
    fn velocity_scales_output_and_reset_silences_every_pad() {
        let loud = DrumSynth::new(SAMPLE_RATE);
        loud.note_on(38, 127);
        let quiet = DrumSynth::new(SAMPLE_RATE);
        quiet.note_on(38, 32);
        assert!(peak(&render(&quiet, 2_048)) < peak(&render(&loud, 2_048)));

        let synth = DrumSynth::new(SAMPLE_RATE);
        for pad in &DRUM_PADS {
            synth.note_on(pad.note, 100);
        }
        render(&synth, 64);
        assert_eq!(synth.active_voice_count(), DRUM_PAD_COUNT);
        synth.reset();
        assert_eq!(synth.active_voice_count(), 0);
        assert_eq!(peak(&render(&synth, 512)), 0.0);
    }

    #[test]
    fn pan_places_a_pad_in_the_stereo_field() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        assert!(synth.set_parameter("kick_pan", -1.0));
        synth.note_on(36, 100);
        let frames = render(&synth, 1_024);
        let left: f32 = frames.iter().map(|frame| frame[0].abs()).sum();
        let right: f32 = frames.iter().map(|frame| frame[1].abs()).sum();
        assert!(left > right * 100.0, "left={left} right={right}");
    }

    #[test]
    fn drum_process_allocates_nothing_and_stays_finite() {
        let synth = DrumSynth::new(SAMPLE_RATE);
        let mut output = [0.0_f32; 2];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            for frame in 0..8_192_usize {
                if frame % 1_024 == 0 {
                    let pad = (frame / 1_024) % DRUM_PAD_COUNT;
                    synth.note_on(DRUM_PADS[pad].note, 100);
                    synth.note_off(DRUM_PADS[pad].note);
                }
                let (left, right) = output.split_at_mut(1);
                synth.process_frame(&mut left[0], &mut right[0]);
            }
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(output.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn every_pad_stays_finite_at_its_parameter_extremes() {
        for rate in [44_100_u32, 48_000, 96_000] {
            let synth = DrumSynth::new(rate);
            for entry in DRUM_PARAMETERS {
                assert!(synth.set_parameter(entry.id, entry.max));
            }
            for pad in &DRUM_PADS {
                synth.note_on(pad.note, 127);
            }
            let frames = render(&synth, rate as usize / 4);
            assert!(frames.iter().flatten().all(|sample| sample.is_finite()));

            for entry in DRUM_PARAMETERS {
                assert!(synth.set_parameter(entry.id, entry.min));
            }
            for pad in &DRUM_PADS {
                synth.note_on(pad.note, 127);
            }
            let frames = render(&synth, rate as usize / 4);
            assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
        }
    }
}

#[cfg(test)]
mod sample_tests {
    use super::*;

    const SAMPLE_RATE: u32 = 48_000;

    /// A short stereo ramp: every frame is distinct, so a misread is visible.
    fn ramp(frames: usize, rate: u32) -> PadSample {
        let data: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value = frame as f32 / frames as f32;
                [value, -value]
            })
            .collect();
        PadSample::new(data.into(), 2, rate).expect("valid layout")
    }

    fn kit_with_kick(sample: PadSample, rate: u32) -> DrumSynth {
        let mut pads: [Option<PadSample>; DRUM_PAD_COUNT] = std::array::from_fn(|_| None);
        pads[0] = Some(sample);
        DrumSynth::with_samples(rate, pads)
    }

    fn render(synth: &DrumSynth, frames: usize) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|_| {
                let mut frame = [0.0_f32; 2];
                let (left, right) = frame.split_at_mut(1);
                synth.process_frame(&mut left[0], &mut right[0]);
                [frame[0], frame[1]]
            })
            .collect()
    }

    #[test]
    fn pad_sample_rejects_layouts_no_pad_could_read() {
        assert!(PadSample::new(Vec::new().into(), 2, 48_000).is_none());
        assert!(PadSample::new(vec![0.0, 1.0].into(), 0, 48_000).is_none());
        assert!(PadSample::new(vec![0.0, 1.0].into(), 2, 0).is_none());
        assert!(PadSample::new(vec![0.0, 1.0, 2.0].into(), 2, 48_000).is_none());
        assert_eq!(
            PadSample::new(vec![0.0, 1.0].into(), 2, 48_000)
                .unwrap()
                .frame_count(),
            1
        );
    }

    #[test]
    fn a_sampled_pad_replaces_its_synthetic_voice_and_ends_with_the_sample() {
        let synth = kit_with_kick(ramp(480, SAMPLE_RATE), SAMPLE_RATE);
        assert!(synth.pad_plays_sample(0));
        assert!(!synth.pad_plays_sample(1));
        assert!(synth.set_parameter("kick_pan", 0.0));
        assert!(synth.set_parameter("kick_gain_db", 0.0));

        synth.note_on(36, 127);
        let frames = render(&synth, 479);
        // The ramp rises, so the sampled pad's output must rise with it.
        assert!(frames[400][0].abs() > frames[10][0].abs());
        // A stereo sample keeps its channels: the ramp is inverted on the right.
        assert!(frames[400][0] > 0.0 && frames[400][1] < 0.0);
        assert_eq!(synth.active_voice_count(), 1);

        // One frame past the end the voice retires itself.
        render(&synth, 4);
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn a_full_decay_plays_the_whole_sample_and_a_short_one_cuts_it() {
        let full = kit_with_kick(ramp(4_800, SAMPLE_RATE), SAMPLE_RATE);
        assert!(full.set_parameter("kick_decay_ms", DRUM_DECAY_FULL_MS));
        full.note_on(36, 127);
        let frames = render(&full, 4_700);
        // Held open, the tail is the loudest part of a rising ramp.
        let tail = frames[4_600][0].abs();
        assert!(tail > frames[100][0].abs(), "tail {tail} did not grow");

        let cut = kit_with_kick(ramp(4_800, SAMPLE_RATE), SAMPLE_RATE);
        assert!(cut.set_parameter("kick_decay_ms", 20.0));
        cut.note_on(36, 127);
        let short = render(&cut, 4_700);
        // Three time constants in, the 20 ms decay is 20 dB down on the held
        // pad, which is still rising with the ramp.
        assert!(short[2_880][0].abs() < frames[2_880][0].abs() / 10.0);
    }

    #[test]
    fn a_sample_recorded_at_another_rate_plays_at_its_own_pitch() {
        // At half the engine rate the sample advances half a frame per frame, so
        // it takes twice as long to run out.
        let synth = kit_with_kick(ramp(480, SAMPLE_RATE / 2), SAMPLE_RATE);
        assert!(synth.set_parameter("kick_decay_ms", DRUM_DECAY_FULL_MS));
        synth.note_on(36, 127);
        render(&synth, 900);
        assert_eq!(synth.active_voice_count(), 1);
        render(&synth, 120);
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn tune_resamples_a_pad_and_tone_tilts_it() {
        let up = kit_with_kick(ramp(480, SAMPLE_RATE), SAMPLE_RATE);
        assert!(up.set_parameter("kick_decay_ms", DRUM_DECAY_FULL_MS));
        assert!(up.set_parameter("kick_tune", 12.0));
        up.note_on(36, 127);
        // An octave up reads two frames per frame, so 240 frames exhaust it.
        render(&up, 241);
        assert_eq!(up.active_voice_count(), 0);

        // A tilt away from the centre must change the signal; the centre must not.
        let flat = kit_with_kick(ramp(480, SAMPLE_RATE), SAMPLE_RATE);
        let bright = kit_with_kick(ramp(480, SAMPLE_RATE), SAMPLE_RATE);
        for synth in [&flat, &bright] {
            assert!(synth.set_parameter("kick_decay_ms", DRUM_DECAY_FULL_MS));
            assert!(synth.set_parameter("kick_pan", 0.0));
        }
        assert!(flat.set_parameter("kick_tone", 0.5));
        assert!(bright.set_parameter("kick_tone", 1.0));
        flat.note_on(36, 100);
        bright.note_on(36, 100);
        let flat_frames = render(&flat, 400);
        let bright_frames = render(&bright, 400);
        assert_ne!(flat_frames[200], bright_frames[200]);
    }

    #[test]
    fn a_sampled_pad_is_choked_and_allocates_nothing() {
        let mut pads: [Option<PadSample>; DRUM_PAD_COUNT] = std::array::from_fn(|_| None);
        pads[4] = Some(ramp(48_000, SAMPLE_RATE));
        let synth = DrumSynth::with_samples(SAMPLE_RATE, pads);
        assert!(synth.set_parameter("open_hat_decay_ms", DRUM_DECAY_FULL_MS));
        synth.note_on(46, 110);
        render(&synth, 480);
        assert_eq!(synth.active_voice_count(), 1);
        synth.note_on(42, 110);
        render(&synth, SAMPLE_RATE as usize * 40 / 1_000);
        assert!(!synth.pads[4].voice.active.load(Ordering::Acquire));

        let mut output = [0.0_f32; 2];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            for frame in 0..8_192_usize {
                if frame % 2_048 == 0 {
                    synth.note_on(46, 100);
                    synth.note_off(46);
                }
                let (left, right) = output.split_at_mut(1);
                synth.process_frame(&mut left[0], &mut right[0]);
            }
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(output.iter().all(|sample| sample.is_finite()));
    }
}
