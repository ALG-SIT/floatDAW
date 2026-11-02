//! Built-in multi-zone sample-playing instrument.
//!
//! Where [`crate::DrumSynth`] maps one sample to one fixed pad, the sampler maps
//! each of its zones across a key range and transposes the sample by how far the
//! played note sits from the zone's root. Voices, parameters and zone samples are
//! atomic or immutable, so the whole instrument is allocation- and lock-free and
//! renders bit-exact across runs.
//!
//! ADR-0090: zone samples are resolved from the project's media pool on the
//! non-RT side and installed at construction. A zone with no sample is silent —
//! unlike a drum pad, a sampler has no synthetic voice to fall back to.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use crate::{
    EnvelopeStage, PITCH_BEND_CENTER, PadSample, ParameterMetadata, StereoProcessor,
    envelope_coefficient, flush_denormal,
};

/// Number of key zones the built-in sampler provides.
pub const SAMPLER_ZONE_COUNT: usize = 8;

/// Number of simultaneous voices the built-in sampler provides.
pub const SAMPLER_VOICE_COUNT: usize = 16;

/// Sentinel stored in a voice that owns no zone.
const VOICE_FREE: u8 = u8::MAX;
/// Sentinel stored while a control-side owner initializes a replacement voice.
const VOICE_RESERVED: u8 = u8::MAX - 1;

/// Amplitude below which a released voice is considered finished.
const SILENCE_LEVEL: f64 = 1.0e-5;

/// Cutoff at or above which the voice filter is bypassed entirely.
///
/// The filter defaults to fully open, and bypassing it there keeps an untouched
/// sampler bit-identical to the file it plays.
const FILTER_OPEN_HZ: f64 = 19_999.0;

/// Parameter-id prefixes, in zone order. Also each zone's stable UI identity.
pub const SAMPLER_ZONE_IDS: [&str; SAMPLER_ZONE_COUNT] = [
    "zone1", "zone2", "zone3", "zone4", "zone5", "zone6", "zone7", "zone8",
];

/// Default root note of every zone: middle C, where a sample plays untransposed.
pub const SAMPLER_DEFAULT_ROOT_NOTE: f64 = 60.0;

/// Expands the seven identical controls every zone exposes under its own prefix.
macro_rules! zone_parameters {
    ($($prefix:literal, $label:literal);* $(;)?) => {
        &[
            ParameterMetadata {
                id: "gain_db",
                name: "Master Gain",
                unit: "dB",
                min: -60.0,
                max: 12.0,
                default: -6.0,
                description: "Sets the level of the whole sampler.",
            },
            ParameterMetadata {
                id: "attack_ms",
                name: "Attack",
                unit: "ms",
                min: 0.1,
                max: 5_000.0,
                default: 1.0,
                description: "Controls how quickly a played note reaches full level.",
            },
            ParameterMetadata {
                id: "decay_ms",
                name: "Decay",
                unit: "ms",
                min: 1.0,
                max: 5_000.0,
                default: 1_000.0,
                description: "Controls how quickly a held note falls to its sustain level.",
            },
            ParameterMetadata {
                id: "sustain",
                name: "Sustain",
                unit: "normalized",
                min: 0.0,
                max: 1.0,
                default: 1.0,
                description: "Sets the level a note keeps while its key is held.",
            },
            ParameterMetadata {
                id: "release_ms",
                name: "Release",
                unit: "ms",
                min: 1.0,
                max: 10_000.0,
                default: 80.0,
                description: "Controls how quickly a released note becomes silent.",
            },
            ParameterMetadata {
                id: "filter_cutoff_hz",
                name: "Filter Cutoff",
                unit: "Hz",
                min: 20.0,
                max: 20_000.0,
                default: 20_000.0,
                description: "Sets the low-pass filter cutoff applied to every zone.",
            },
            ParameterMetadata {
                id: "filter_resonance",
                name: "Filter Resonance",
                unit: "normalized",
                min: 0.0,
                max: 1.0,
                default: 0.0,
                description: "Emphasises the frequencies around the filter cutoff.",
            },
            ParameterMetadata {
                id: "velocity_sensitivity",
                name: "Velocity Sensitivity",
                unit: "normalized",
                min: 0.0,
                max: 1.0,
                default: 0.7,
                description: "Sets how much playing velocity changes the level.",
            },
            $(
                ParameterMetadata {
                    id: concat!($prefix, "_root_note"),
                    name: concat!($label, " Root Note"),
                    unit: "note",
                    min: 0.0,
                    max: 127.0,
                    default: SAMPLER_DEFAULT_ROOT_NOTE,
                    description: concat!(
                        "MIDI note at which ", $label, " plays its sample untransposed."
                    ),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_low_note"),
                    name: concat!($label, " Low Key"),
                    unit: "note",
                    min: 0.0,
                    max: 127.0,
                    default: 0.0,
                    description: concat!("Lowest MIDI note ", $label, " answers."),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_high_note"),
                    name: concat!($label, " High Key"),
                    unit: "note",
                    min: 0.0,
                    max: 127.0,
                    default: 127.0,
                    description: concat!("Highest MIDI note ", $label, " answers."),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_tune"),
                    name: concat!($label, " Tune"),
                    unit: "semitones",
                    min: -24.0,
                    max: 24.0,
                    default: 0.0,
                    description: concat!("Shifts ", $label, " up or down in semitones."),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_gain_db"),
                    name: concat!($label, " Gain"),
                    unit: "dB",
                    min: -60.0,
                    max: 12.0,
                    default: 0.0,
                    description: concat!("Sets the level of ", $label, " within the sampler."),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_pan"),
                    name: concat!($label, " Pan"),
                    unit: "normalized",
                    min: -1.0,
                    max: 1.0,
                    default: 0.0,
                    description: concat!(
                        "Places ", $label, " in the stereo field, where -1 is left."
                    ),
                },
                ParameterMetadata {
                    id: concat!($prefix, "_loop"),
                    name: concat!($label, " Loop"),
                    unit: "choice",
                    min: 0.0,
                    max: 1.0,
                    default: 0.0,
                    description: concat!(
                        "Repeats ", $label, "'s sample from the start while the key is held."
                    ),
                },
            )*
        ]
    };
}

/// Stable built-in sampler parameter metadata.
///
/// Eight global controls shape every zone, and each zone repeats the same seven
/// controls under its own prefix, so `zone1_tune` and `zone5_tune` mean the same
/// thing on their own zone.
pub const SAMPLER_PARAMETERS: &[ParameterMetadata] = zone_parameters![
    "zone1", "Zone 1";
    "zone2", "Zone 2";
    "zone3", "Zone 3";
    "zone4", "Zone 4";
    "zone5", "Zone 5";
    "zone6", "Zone 6";
    "zone7", "Zone 7";
    "zone8", "Zone 8";
];

/// Returns the parameter-id prefix of one zone, or `None` past the last zone.
pub fn sampler_zone_parameter_prefix(zone: usize) -> Option<&'static str> {
    SAMPLER_ZONE_IDS.get(zone).copied()
}

/// Returns the documented default of one sampler parameter.
pub fn sampler_parameter_default(id: &str) -> Option<f64> {
    SAMPLER_PARAMETERS
        .iter()
        .find(|parameter| parameter.id == id)
        .map(|parameter| parameter.default)
}

/// One key zone: the sample it plays and the controls that place it.
struct Zone {
    sample: Option<PadSample>,
    root_note: AtomicU8,
    low_note: AtomicU8,
    high_note: AtomicU8,
    tune: AtomicU64,
    gain_db: AtomicU64,
    pan: AtomicU64,
    looping: AtomicBool,
}

impl Zone {
    fn new(sample: Option<PadSample>) -> Self {
        Self {
            sample,
            root_note: AtomicU8::new(SAMPLER_DEFAULT_ROOT_NOTE as u8),
            low_note: AtomicU8::new(0),
            high_note: AtomicU8::new(127),
            tune: AtomicU64::new(0.0_f64.to_bits()),
            gain_db: AtomicU64::new(0.0_f64.to_bits()),
            pan: AtomicU64::new(0.0_f64.to_bits()),
            looping: AtomicBool::new(false),
        }
    }

    fn load(&self, value: &AtomicU64) -> f64 {
        f64::from_bits(value.load(Ordering::Acquire))
    }

    /// Whether this zone can answer `note`: it needs a sample and the key range.
    fn answers(&self, note: u8) -> bool {
        self.sample.is_some()
            && note >= self.low_note.load(Ordering::Acquire)
            && note <= self.high_note.load(Ordering::Acquire)
    }
}

/// One polyphonic voice. Every field is atomic so the control side can start and
/// release notes while the audio callback advances the voice it is reading.
struct SamplerVoice {
    processing: AtomicBool,
    generation: AtomicU32,
    pending_release_generation: AtomicU32,
    zone: AtomicU8,
    note: AtomicU8,
    scope: AtomicU8,
    velocity: AtomicU64,
    position: AtomicU64,
    stage: AtomicU8,
    level: AtomicU64,
    age: AtomicU64,
    key_down: AtomicBool,
    filter_left_band: AtomicU64,
    filter_left_low: AtomicU64,
    filter_right_band: AtomicU64,
    filter_right_low: AtomicU64,
}

impl SamplerVoice {
    fn new() -> Self {
        Self {
            processing: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            pending_release_generation: AtomicU32::new(0),
            zone: AtomicU8::new(VOICE_FREE),
            note: AtomicU8::new(0),
            scope: AtomicU8::new(0),
            velocity: AtomicU64::new(0.0_f64.to_bits()),
            position: AtomicU64::new(0.0_f64.to_bits()),
            stage: AtomicU8::new(EnvelopeStage::Off as u8),
            level: AtomicU64::new(0.0_f64.to_bits()),
            age: AtomicU64::new(0),
            key_down: AtomicBool::new(false),
            filter_left_band: AtomicU64::new(0.0_f64.to_bits()),
            filter_left_low: AtomicU64::new(0.0_f64.to_bits()),
            filter_right_band: AtomicU64::new(0.0_f64.to_bits()),
            filter_right_low: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn clear_state(&self) {
        self.stage
            .store(EnvelopeStage::Off as u8, Ordering::Relaxed);
        self.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.position.store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.key_down.store(false, Ordering::Relaxed);
        self.pending_release_generation.store(0, Ordering::Relaxed);
        self.filter_left_band
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_left_low
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_right_band
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
        self.filter_right_low
            .store(0.0_f64.to_bits(), Ordering::Relaxed);
    }

    fn reserve_for_reuse(&self) {
        self.zone.store(VOICE_RESERVED, Ordering::Release);
        self.clear_state();
    }

    fn free(&self) {
        self.zone.store(VOICE_FREE, Ordering::Release);
        self.clear_state();
    }
}

/// Allocation-free, sixteen-voice multi-zone sampler.
pub struct Sampler {
    sample_rate: f64,
    gain_db: AtomicU64,
    attack_ms: AtomicU64,
    decay_ms: AtomicU64,
    sustain: AtomicU64,
    release_ms: AtomicU64,
    filter_cutoff_hz: AtomicU64,
    filter_resonance: AtomicU64,
    velocity_sensitivity: AtomicU64,
    pitch_bend: AtomicU32,
    pitch_bend_range: AtomicU32,
    sustain_pedal_scopes: AtomicU32,
    next_age: AtomicU64,
    zones: [Zone; SAMPLER_ZONE_COUNT],
    voices: [SamplerVoice; SAMPLER_VOICE_COUNT],
}

impl Sampler {
    /// Creates a silent sampler whose zones play nothing yet.
    pub fn new(sample_rate: u32) -> Self {
        Self::with_samples(sample_rate, [const { None }; SAMPLER_ZONE_COUNT])
    }

    /// Creates a sampler whose zones play the resolved samples, in zone order.
    pub fn with_samples(
        sample_rate: u32,
        samples: [Option<PadSample>; SAMPLER_ZONE_COUNT],
    ) -> Self {
        Self {
            sample_rate: f64::from(sample_rate.max(1)),
            gain_db: AtomicU64::new((-6.0_f64).to_bits()),
            attack_ms: AtomicU64::new(1.0_f64.to_bits()),
            decay_ms: AtomicU64::new(1_000.0_f64.to_bits()),
            sustain: AtomicU64::new(1.0_f64.to_bits()),
            release_ms: AtomicU64::new(80.0_f64.to_bits()),
            filter_cutoff_hz: AtomicU64::new(20_000.0_f64.to_bits()),
            filter_resonance: AtomicU64::new(0.0_f64.to_bits()),
            velocity_sensitivity: AtomicU64::new(0.7_f64.to_bits()),
            pitch_bend: AtomicU32::new(u32::from(PITCH_BEND_CENTER)),
            pitch_bend_range: AtomicU32::new(2),
            sustain_pedal_scopes: AtomicU32::new(0),
            next_age: AtomicU64::new(1),
            zones: samples.map(Zone::new),
            voices: std::array::from_fn(|_| SamplerVoice::new()),
        }
    }

    /// Returns whether one zone has a sample to play.
    pub fn zone_has_sample(&self, zone: usize) -> bool {
        self.zones
            .get(zone)
            .is_some_and(|zone| zone.sample.is_some())
    }

    /// Applies one display-domain parameter without allocation or locking.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        if let Some((zone, field)) = zone_parameter_target(id) {
            return self.set_zone_parameter(&self.zones[zone], field, value);
        }
        let target = match id {
            "gain_db" if (-60.0..=12.0).contains(&value) => &self.gain_db,
            "attack_ms" if (0.1..=5_000.0).contains(&value) => &self.attack_ms,
            "decay_ms" if (1.0..=5_000.0).contains(&value) => &self.decay_ms,
            "sustain" if (0.0..=1.0).contains(&value) => &self.sustain,
            "release_ms" if (1.0..=10_000.0).contains(&value) => &self.release_ms,
            "filter_cutoff_hz" if (20.0..=20_000.0).contains(&value) => &self.filter_cutoff_hz,
            "filter_resonance" if (0.0..=1.0).contains(&value) => &self.filter_resonance,
            "velocity_sensitivity" if (0.0..=1.0).contains(&value) => &self.velocity_sensitivity,
            _ => return false,
        };
        target.store(value.to_bits(), Ordering::Release);
        true
    }

    fn set_zone_parameter(&self, zone: &Zone, field: &str, value: f64) -> bool {
        // A key number is an integer on the wire as well as in the model, so a
        // fractional value from an automation ramp lands on the nearest key
        // instead of being rejected mid-gesture.
        let note = |target: &AtomicU8| {
            if !(0.0..=127.0).contains(&value) {
                return false;
            }
            target.store(value.round() as u8, Ordering::Release);
            true
        };
        match field {
            "root_note" => note(&zone.root_note),
            "low_note" => note(&zone.low_note),
            "high_note" => note(&zone.high_note),
            "loop" => {
                if !(0.0..=1.0).contains(&value) {
                    return false;
                }
                zone.looping.store(value >= 0.5, Ordering::Release);
                true
            }
            "tune" if (-24.0..=24.0).contains(&value) => {
                zone.tune.store(value.to_bits(), Ordering::Release);
                true
            }
            "gain_db" if (-60.0..=12.0).contains(&value) => {
                zone.gain_db.store(value.to_bits(), Ordering::Release);
                true
            }
            "pan" if (-1.0..=1.0).contains(&value) => {
                zone.pan.store(value.to_bits(), Ordering::Release);
                true
            }
            _ => false,
        }
    }

    /// Reads one display-domain parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        if let Some((zone, field)) = zone_parameter_target(id) {
            let zone = &self.zones[zone];
            return match field {
                "root_note" => Some(f64::from(zone.root_note.load(Ordering::Acquire))),
                "low_note" => Some(f64::from(zone.low_note.load(Ordering::Acquire))),
                "high_note" => Some(f64::from(zone.high_note.load(Ordering::Acquire))),
                "loop" => Some(f64::from(u8::from(zone.looping.load(Ordering::Acquire)))),
                "tune" => Some(zone.load(&zone.tune)),
                "gain_db" => Some(zone.load(&zone.gain_db)),
                "pan" => Some(zone.load(&zone.pan)),
                _ => None,
            };
        }
        let value = match id {
            "gain_db" => &self.gain_db,
            "attack_ms" => &self.attack_ms,
            "decay_ms" => &self.decay_ms,
            "sustain" => &self.sustain,
            "release_ms" => &self.release_ms,
            "filter_cutoff_hz" => &self.filter_cutoff_hz,
            "filter_resonance" => &self.filter_resonance,
            "velocity_sensitivity" => &self.velocity_sensitivity,
            _ => return None,
        };
        Some(f64::from_bits(value.load(Ordering::Acquire)))
    }

    /// Returns the zone that answers `note`, or `None` when no zone covers it.
    ///
    /// Among the zones whose key range contains the note, the one whose root is
    /// nearest wins, so several full-range zones split the keyboard by their
    /// root notes without any range editing. Ties go to the lower zone, which
    /// keeps the choice deterministic and therefore bit-exact across renders.
    pub fn zone_for_note(&self, note: u8) -> Option<usize> {
        self.zones
            .iter()
            .enumerate()
            .filter(|(_, zone)| zone.answers(note))
            // `min_by_key` keeps the first of equal keys, which is the lower zone.
            .min_by_key(|(_, zone)| {
                (i16::from(zone.root_note.load(Ordering::Acquire)) - i16::from(note)).abs()
            })
            .map(|(index, _)| index)
    }

    /// Starts a scope-0 MIDI note, stealing the oldest voice when all are busy.
    ///
    /// A note no zone answers starts nothing: a sampler has no sound of its own.
    pub fn note_on(&self, note: u8, velocity: u8) {
        self.note_on_scoped(note, velocity, 0);
    }

    /// Starts a note owned by `scope`, stealing the oldest voice when full.
    ///
    /// Scopes `0..=15` are timeline channels and `16..=31` are live channels.
    /// Other values are ignored. This lets timeline playback release its own
    /// same-pitch voices without cutting off a live audition. The value is
    /// stored with the voice and is accessed atomically on the audio path.
    pub fn note_on_scoped(&self, note: u8, velocity: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        if velocity == 0 {
            self.note_off_scoped(note, scope);
            return;
        }
        let Some(zone) = self.zone_for_note(note) else {
            return;
        };
        let mut attempted = 0_u16;
        let mut claimed = None;
        for _ in 0..SAMPLER_VOICE_COUNT {
            let candidate = self
                .voices
                .iter()
                .enumerate()
                .filter(|(index, _)| attempted & (1 << index) == 0)
                .min_by_key(|(_, voice)| {
                    let zone = voice.zone.load(Ordering::Acquire);
                    let age = voice.age.load(Ordering::Acquire);
                    (zone != VOICE_FREE, age)
                });
            let Some((index, voice)) = candidate else {
                break;
            };
            attempted |= 1 << index;
            let old_zone = voice.zone.load(Ordering::Acquire);
            let old_age = voice.age.load(Ordering::Acquire);
            if voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            if voice.zone.load(Ordering::Acquire) != old_zone
                || voice.age.load(Ordering::Acquire) != old_age
            {
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            claimed = Some(voice);
            break;
        }
        let Some(voice) = claimed else {
            return;
        };
        voice.reserve_for_reuse();
        voice.generation.fetch_add(1, Ordering::Relaxed);
        voice.note.store(note, Ordering::Relaxed);
        voice.scope.store(scope, Ordering::Relaxed);
        voice
            .velocity
            .store((f64::from(velocity) / 127.0).to_bits(), Ordering::Relaxed);
        voice.position.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice.level.store(0.0_f64.to_bits(), Ordering::Relaxed);
        voice
            .stage
            .store(EnvelopeStage::Attack as u8, Ordering::Relaxed);
        voice.age.store(
            self.next_age.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        voice.key_down.store(true, Ordering::Relaxed);
        // Published last: the callback reads the zone first, so every other
        // field is already in place by the time it can see this voice.
        voice.zone.store(zone as u8, Ordering::Release);
        voice.processing.store(false, Ordering::Release);
    }

    /// Releases the oldest held scope-0 voice matching a MIDI note number.
    pub fn note_off(&self, note: u8) {
        self.note_off_scoped(note, 0);
    }

    /// Releases the oldest held voice matching both note and ownership scope.
    pub fn note_off_scoped(&self, note: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        let mut attempted = 0_u16;
        for _ in 0..SAMPLER_VOICE_COUNT {
            let candidate = self
                .voices
                .iter()
                .enumerate()
                .filter(|(index, voice)| {
                    let zone = voice.zone.load(Ordering::Acquire);
                    attempted & (1 << index) == 0
                        && zone != VOICE_FREE
                        && zone != VOICE_RESERVED
                        && voice.note.load(Ordering::Acquire) == note
                        && voice.scope.load(Ordering::Acquire) == scope
                        && voice.key_down.load(Ordering::Acquire)
                })
                .min_by_key(|(_, voice)| voice.age.load(Ordering::Acquire));
            let Some((index, voice)) = candidate else {
                return;
            };
            attempted |= 1 << index;
            let generation = voice.generation.load(Ordering::Acquire);
            if self.release_voice_snapshot(voice, note, scope, generation) {
                return;
            }
        }
    }

    fn release_voice_snapshot(
        &self,
        voice: &SamplerVoice,
        note: u8,
        scope: u8,
        generation: u32,
    ) -> bool {
        if voice
            .processing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let zone = voice.zone.load(Ordering::Acquire);
            let identity_matches = zone != VOICE_FREE
                && zone != VOICE_RESERVED
                && voice.note.load(Ordering::Acquire) == note
                && voice.scope.load(Ordering::Acquire) == scope
                && voice.key_down.load(Ordering::Acquire)
                && voice.generation.load(Ordering::Acquire) == generation;
            if identity_matches {
                voice
                    .pending_release_generation
                    .store(generation, Ordering::Release);
            }
            return identity_matches;
        }
        let zone = voice.zone.load(Ordering::Acquire);
        let matched = zone != VOICE_FREE
            && zone != VOICE_RESERVED
            && voice.note.load(Ordering::Acquire) == note
            && voice.scope.load(Ordering::Acquire) == scope
            && voice.key_down.load(Ordering::Acquire)
            && voice.generation.load(Ordering::Acquire) == generation;
        if matched {
            voice.key_down.store(false, Ordering::Release);
            if !self.sustain_is_down(scope) {
                voice
                    .stage
                    .store(EnvelopeStage::Release as u8, Ordering::Release);
            }
        }
        voice.processing.store(false, Ordering::Release);
        matched
    }

    /// Returns whether a live-scope voice is held by its key or the sustain pedal.
    pub fn has_live_notes(&self) -> bool {
        self.voices.iter().any(|voice| {
            let zone = voice.zone.load(Ordering::Acquire);
            if zone == VOICE_RESERVED {
                return true;
            }
            if zone == VOICE_FREE || voice.scope.load(Ordering::Acquire) & 0x10 == 0 {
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

    /// Applies one fourteen-bit MIDI pitch-bend value to every sounding voice.
    pub fn pitch_bend(&self, value: u16) {
        self.pitch_bend
            .store(u32::from(value.min(16_383)), Ordering::Release);
    }

    /// Sets the pitch bend sensitivity in semitones.
    pub fn set_pitch_bend_range(&self, value: u8) {
        self.pitch_bend_range
            .store(u32::from(value.clamp(1, 24)), Ordering::Release);
    }

    /// Applies the sustain pedal and harmlessly ignores unknown controllers.
    pub fn control_change(&self, controller: u8, value: u8) {
        self.control_change_scoped(controller, value, 0);
    }

    /// Applies sustain and All Notes Off only to one source/channel scope.
    pub fn control_change_scoped(&self, controller: u8, value: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        if controller != 64 {
            if controller == 123 {
                self.all_notes_off_scoped(scope);
            }
            return;
        }
        let enabled = value.min(127) >= 64;
        let mask = 1_u32 << scope;
        let previous = if enabled {
            self.sustain_pedal_scopes.fetch_or(mask, Ordering::AcqRel)
        } else {
            self.sustain_pedal_scopes.fetch_and(!mask, Ordering::AcqRel)
        };
        if previous & mask != 0 && !enabled {
            for voice in &self.voices {
                let zone = voice.zone.load(Ordering::Acquire);
                let voice_scope = voice.scope.load(Ordering::Acquire);
                let generation = voice.generation.load(Ordering::Acquire);
                if zone != VOICE_FREE
                    && zone != VOICE_RESERVED
                    && voice_scope == scope
                    && !voice.key_down.load(Ordering::Acquire)
                {
                    self.release_sustained_voice(voice, scope, generation);
                }
            }
        }
    }

    fn release_sustained_voice(&self, voice: &SamplerVoice, scope: u8, generation: u32) {
        if voice
            .processing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            let zone = voice.zone.load(Ordering::Acquire);
            if zone != VOICE_FREE
                && zone != VOICE_RESERVED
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
            return;
        }
        let zone = voice.zone.load(Ordering::Acquire);
        if zone != VOICE_FREE
            && zone != VOICE_RESERVED
            && voice.scope.load(Ordering::Acquire) == scope
            && voice.generation.load(Ordering::Acquire) == generation
            && !voice.key_down.load(Ordering::Acquire)
            && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire)) != EnvelopeStage::Release
        {
            voice
                .stage
                .store(EnvelopeStage::Release as u8, Ordering::Release);
        }
        voice.processing.store(false, Ordering::Release);
    }

    fn all_notes_off_scoped(&self, scope: u8) {
        for voice in &self.voices {
            let zone = voice.zone.load(Ordering::Acquire);
            if zone != VOICE_FREE
                && zone != VOICE_RESERVED
                && voice.scope.load(Ordering::Acquire) == scope
                && voice.key_down.load(Ordering::Acquire)
            {
                let note = voice.note.load(Ordering::Acquire);
                let generation = voice.generation.load(Ordering::Acquire);
                self.release_voice_snapshot(voice, note, scope, generation);
            }
        }
    }

    fn sustain_is_down(&self, scope: u8) -> bool {
        self.sustain_pedal_scopes.load(Ordering::Acquire) & (1_u32 << scope.min(31)) != 0
    }

    /// Ignored: the sampler exposes its character through parameters.
    pub fn channel_pressure(&self, _value: u8) {}

    /// Clears every voice without changing parameters or zone samples.
    pub fn reset(&self) {
        for voice in &self.voices {
            voice.free();
        }
        self.next_age.store(1, Ordering::Relaxed);
    }

    /// Returns the number of voices still sounding.
    pub fn active_voice_count(&self) -> usize {
        self.voices
            .iter()
            .filter(|voice| {
                let zone = voice.zone.load(Ordering::Acquire);
                zone != VOICE_FREE && zone != VOICE_RESERVED
            })
            .count()
    }

    /// Generates and adds one stereo sampler frame.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let master = 10.0_f64.powf(f64::from_bits(self.gain_db.load(Ordering::Acquire)) / 20.0);
        let attack = envelope_coefficient(self.sample_rate, self.load(&self.attack_ms));
        let decay = envelope_coefficient(self.sample_rate, self.load(&self.decay_ms));
        let sustain = self.load(&self.sustain);
        let release = envelope_coefficient(self.sample_rate, self.load(&self.release_ms));
        let cutoff = self.load(&self.filter_cutoff_hz);
        let resonance = self.load(&self.filter_resonance);
        let velocity_sensitivity = self.load(&self.velocity_sensitivity);
        let bend = self.bend_semitones();
        let mut output_left = 0.0_f64;
        let mut output_right = 0.0_f64;

        for voice in &self.voices {
            if voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            let index = voice.zone.load(Ordering::Acquire);
            if index == VOICE_FREE || index == VOICE_RESERVED {
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            let generation = voice.generation.load(Ordering::Acquire);
            let pending_release = voice.pending_release_generation.swap(0, Ordering::AcqRel);
            if pending_release != 0 && pending_release == generation {
                voice.key_down.store(false, Ordering::Release);
                if !self.sustain_is_down(voice.scope.load(Ordering::Acquire)) {
                    voice
                        .stage
                        .store(EnvelopeStage::Release as u8, Ordering::Release);
                }
            }
            let zone = &self.zones[usize::from(index)];
            let Some(sample) = zone.sample.as_ref() else {
                // The zone lost its sample between note-on and here, which only
                // a rebuilt graph can do; the voice has nothing left to play.
                voice.free();
                voice.processing.store(false, Ordering::Release);
                continue;
            };
            let Some(level) = advance_envelope(voice, attack, decay, sustain, release) else {
                voice.free();
                voice.processing.store(false, Ordering::Release);
                continue;
            };

            let position = f64::from_bits(voice.position.load(Ordering::Relaxed));
            let frames = sample.frame_count() as f64;
            if position >= frames {
                voice.free();
                voice.processing.store(false, Ordering::Release);
                continue;
            }
            let looping = zone.looping.load(Ordering::Relaxed);
            let (mut sample_left, mut sample_right) = if looping {
                sample.read_looped(position)
            } else {
                sample.read(position)
            };
            // The file's own rate is folded into the step, so a 44.1 kHz sample
            // plays at the right pitch in a 48 kHz project with no resampling pass.
            let semitones = f64::from(voice.note.load(Ordering::Relaxed))
                - f64::from(zone.root_note.load(Ordering::Relaxed))
                + zone.load(&zone.tune)
                + bend;
            let step =
                f64::from(sample.sample_rate()) / self.sample_rate * 2.0_f64.powf(semitones / 12.0);
            let mut next = position + step;
            if next >= frames && looping {
                // Whole-sample loop: a held key repeats the file from its start.
                next -= frames * (next / frames).floor();
            }
            voice.position.store(next.to_bits(), Ordering::Relaxed);

            if cutoff < FILTER_OPEN_HZ || resonance > 0.0 {
                sample_left = low_pass(
                    &voice.filter_left_band,
                    &voice.filter_left_low,
                    sample_left,
                    self.sample_rate,
                    cutoff,
                    resonance,
                );
                sample_right = low_pass(
                    &voice.filter_right_band,
                    &voice.filter_right_low,
                    sample_right,
                    self.sample_rate,
                    cutoff,
                    resonance,
                );
            }

            let velocity = f64::from_bits(voice.velocity.load(Ordering::Relaxed));
            let gain = 10.0_f64.powf(zone.load(&zone.gain_db) / 20.0)
                * level
                * (1.0 - velocity_sensitivity + velocity_sensitivity * velocity);
            // Equal-power pan keeps a centred zone as loud as a hard-panned one.
            let angle = (zone.load(&zone.pan) + 1.0) * std::f64::consts::FRAC_PI_4;
            output_left += flush_denormal(sample_left * gain) * angle.cos();
            output_right += flush_denormal(sample_right * gain) * angle.sin();
            voice.processing.store(false, Ordering::Release);
        }

        *left += flush_denormal(output_left * master) as f32;
        *right += flush_denormal(output_right * master) as f32;
    }

    fn load(&self, value: &AtomicU64) -> f64 {
        f64::from_bits(value.load(Ordering::Acquire))
    }

    fn bend_semitones(&self) -> f64 {
        let bend = self.pitch_bend.load(Ordering::Acquire) as u16;
        let normalized = if bend >= PITCH_BEND_CENTER {
            f64::from(bend - PITCH_BEND_CENTER) / 8_191.0
        } else {
            -f64::from(PITCH_BEND_CENTER - bend) / 8_192.0
        };
        normalized * f64::from(self.pitch_bend_range.load(Ordering::Acquire))
    }
}

impl StereoProcessor for Sampler {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        SAMPLER_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Sampler::set_parameter(self, id, value)
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        Sampler::parameter(self, id)
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }

    fn reset(&mut self) {
        Sampler::reset(self);
    }
}

/// Advances one voice's amplitude envelope, returning `None` once it is silent.
fn advance_envelope(
    voice: &SamplerVoice,
    attack: f64,
    decay: f64,
    sustain: f64,
    release: f64,
) -> Option<f64> {
    let stage = EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire));
    let previous = f64::from_bits(voice.level.load(Ordering::Relaxed));
    let (level, next) = match stage {
        EnvelopeStage::Attack => {
            let level = 1.0 - attack * (1.0 - previous);
            if level >= 0.999 {
                (1.0, EnvelopeStage::Decay)
            } else {
                (level, stage)
            }
        }
        EnvelopeStage::Decay => {
            let level = sustain + decay * (previous - sustain);
            if (level - sustain).abs() <= SILENCE_LEVEL {
                (sustain, EnvelopeStage::Sustain)
            } else {
                (level, stage)
            }
        }
        EnvelopeStage::Sustain => (sustain, stage),
        EnvelopeStage::Release => {
            let level = release * previous;
            if level <= SILENCE_LEVEL {
                (0.0, EnvelopeStage::Off)
            } else {
                (level, stage)
            }
        }
        EnvelopeStage::Off => (0.0, EnvelopeStage::Off),
    };
    if next == EnvelopeStage::Off {
        return None;
    }
    voice.level.store(level.to_bits(), Ordering::Relaxed);
    if next != stage {
        voice.stage.store(next as u8, Ordering::Relaxed);
    }
    // A sustain of zero holds a voice at silence forever, so a decayed note that
    // is no longer audible frees its voice rather than occupying the polyphony.
    if level <= SILENCE_LEVEL && !matches!(next, EnvelopeStage::Attack) {
        return None;
    }
    Some(level)
}

/// One trapezoidal state-variable low-pass step after Simper (2013).
fn low_pass(
    band_state: &AtomicU64,
    low_state: &AtomicU64,
    input: f64,
    sample_rate: f64,
    cutoff: f64,
    resonance: f64,
) -> f64 {
    let g = (std::f64::consts::PI * cutoff.clamp(20.0, sample_rate * 0.499) / sample_rate).tan();
    let k = (2.0 - 1.9 * resonance).clamp(0.1, 2.0);
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    let a3 = g * a2;
    let ic1eq = f64::from_bits(band_state.load(Ordering::Relaxed));
    let ic2eq = f64::from_bits(low_state.load(Ordering::Relaxed));
    let v3 = input - ic2eq;
    let v1 = a1 * ic1eq + a2 * v3;
    let v2 = ic2eq + a2 * ic1eq + a3 * v3;
    band_state.store(
        flush_denormal(2.0 * v1 - ic1eq).to_bits(),
        Ordering::Relaxed,
    );
    low_state.store(
        flush_denormal(2.0 * v2 - ic2eq).to_bits(),
        Ordering::Relaxed,
    );
    v2
}

/// Splits `zoneN` + `_` + `field` without allocating.
fn zone_parameter_target(id: &str) -> Option<(usize, &str)> {
    SAMPLER_ZONE_IDS
        .iter()
        .enumerate()
        .find_map(|(index, zone)| {
            id.strip_prefix(zone)
                .and_then(|rest| rest.strip_prefix('_'))
                .map(|field| (index, field))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const SAMPLE_RATE: u32 = 48_000;

    #[test]
    fn pitch_bend_uses_configured_range() {
        let sampler = Sampler::new(SAMPLE_RATE);
        sampler.pitch_bend(16_383);
        assert_eq!(sampler.bend_semitones(), 2.0);
        sampler.set_pitch_bend_range(24);
        assert_eq!(sampler.bend_semitones(), 24.0);
        sampler.pitch_bend(0);
        assert_eq!(sampler.bend_semitones(), -24.0);
    }

    /// A short stereo ramp: every frame differs, so a transposition is visible.
    fn test_sample(frames: usize) -> PadSample {
        let data: Vec<f32> = (0..frames)
            .flat_map(|index| {
                let value = (index as f32 / frames as f32) * 0.8 + 0.2;
                [value, -value]
            })
            .collect();
        PadSample::new(Arc::from(data.into_boxed_slice()), 2, SAMPLE_RATE)
            .expect("test sample is well formed")
    }

    fn sampler_with(zone: usize, sample: PadSample) -> Sampler {
        let mut samples: [Option<PadSample>; SAMPLER_ZONE_COUNT] =
            [const { None }; SAMPLER_ZONE_COUNT];
        samples[zone] = Some(sample);
        Sampler::with_samples(SAMPLE_RATE, samples)
    }

    fn render(sampler: &Sampler, frames: usize) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|_| {
                let mut frame = [0.0_f32; 2];
                let (left, right) = frame.split_at_mut(1);
                sampler.process_frame(&mut left[0], &mut right[0]);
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
    fn every_zone_has_the_same_seven_controls_exactly_once() {
        assert_eq!(SAMPLER_PARAMETERS.len(), 8 + SAMPLER_ZONE_COUNT * 7);
        let mut ids: Vec<&str> = SAMPLER_PARAMETERS.iter().map(|entry| entry.id).collect();
        ids.sort_unstable();
        let unique = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), unique, "parameter ids must be unique");

        for zone in SAMPLER_ZONE_IDS {
            for field in [
                "root_note",
                "low_note",
                "high_note",
                "tune",
                "gain_db",
                "pan",
                "loop",
            ] {
                let id = format!("{zone}_{field}");
                assert!(
                    SAMPLER_PARAMETERS.iter().any(|entry| entry.id == id),
                    "{id} has no metadata entry"
                );
                assert!(
                    sampler_parameter_default(&id).is_some(),
                    "{id} has no default"
                );
            }
        }
    }

    #[test]
    fn every_documented_default_is_accepted_and_reads_back() {
        let sampler = Sampler::new(SAMPLE_RATE);
        for parameter in SAMPLER_PARAMETERS {
            assert!(
                sampler.set_parameter(parameter.id, parameter.default),
                "{} rejected its own default",
                parameter.id
            );
            assert_eq!(
                sampler.parameter(parameter.id),
                Some(parameter.default),
                "{}",
                parameter.id
            );
            assert!(
                !sampler.set_parameter(parameter.id, parameter.max + 1.0),
                "{} accepted a value above its maximum",
                parameter.id
            );
            assert!(
                !sampler.set_parameter(parameter.id, f64::NAN),
                "{} accepted NaN",
                parameter.id
            );
        }
        assert!(!sampler.set_parameter("zone9_tune", 0.0));
        assert!(sampler.parameter("no_such_parameter").is_none());
    }

    #[test]
    fn a_zone_without_a_sample_is_silent() {
        let sampler = Sampler::new(SAMPLE_RATE);
        sampler.note_on(60, 127);
        assert_eq!(sampler.active_voice_count(), 0);
        assert_eq!(peak(&render(&sampler, 256)), 0.0);
    }

    #[test]
    fn a_loaded_zone_sounds_and_frees_its_voice_at_the_end_of_the_sample() {
        let sampler = sampler_with(0, test_sample(128));
        sampler.set_parameter("gain_db", 0.0);
        sampler.note_on(60, 127);
        assert_eq!(sampler.active_voice_count(), 1);
        let frames = render(&sampler, 128);
        assert!(peak(&frames) > 0.1, "a loaded zone must be audible");
        render(&sampler, 32);
        assert_eq!(
            sampler.active_voice_count(),
            0,
            "a one-shot voice must free itself when the sample ends"
        );
    }

    #[test]
    fn scoped_note_off_releases_timeline_voice_without_cutting_same_pitch_live_voice() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("zone1_loop", 1.0);
        sampler.note_on_scoped(60, 100, 0x10 | 9);
        sampler.note_on_scoped(60, 100, 9);
        sampler.note_on_scoped(60, 100, 2);

        sampler.note_off_scoped(60, 9);

        assert!(sampler.has_live_notes());
        assert!(sampler.voices.iter().any(|voice| {
            voice.zone.load(Ordering::Acquire) != VOICE_FREE
                && voice.note.load(Ordering::Acquire) == 60
                && voice.scope.load(Ordering::Acquire) == (0x10 | 9)
                && voice.key_down.load(Ordering::Acquire)
        }));
        assert!(sampler.voices.iter().any(|voice| {
            voice.zone.load(Ordering::Acquire) != VOICE_FREE
                && voice.note.load(Ordering::Acquire) == 60
                && voice.scope.load(Ordering::Acquire) == 2
                && voice.key_down.load(Ordering::Acquire)
        }));
        assert!(!sampler.voices.iter().any(|voice| {
            voice.zone.load(Ordering::Acquire) != VOICE_FREE
                && voice.note.load(Ordering::Acquire) == 60
                && voice.scope.load(Ordering::Acquire) == 9
                && voice.key_down.load(Ordering::Acquire)
        }));

        sampler.note_off_scoped(60, 2);
        assert!(sampler.has_live_notes());
        sampler.note_off_scoped(60, 0x10 | 9);
        assert!(!sampler.has_live_notes());
    }

    #[test]
    fn reserved_live_voice_is_visible_until_its_scope_is_published() {
        let sampler = sampler_with(0, test_sample(4_096));
        let voice = &sampler.voices[0];
        assert!(
            voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        );
        voice.reserve_for_reuse();
        voice.generation.fetch_add(1, Ordering::Relaxed);
        // During this window the new scope and note have not been published.
        assert_eq!(voice.scope.load(Ordering::Acquire), 0);
        assert!(sampler.has_live_notes());
        voice.processing.store(false, Ordering::Release);

        // The callback recognizes the reservation marker without treating it
        // as a zone index, and leaves the reserved voice untouched.
        render(&sampler, 1);
        assert_eq!(sampler.active_voice_count(), 0);
        assert_eq!(voice.zone.load(Ordering::Acquire), VOICE_RESERVED);
        assert!(sampler.has_live_notes());

        assert!(
            voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        );
        voice.note.store(60, Ordering::Relaxed);
        voice.scope.store(16, Ordering::Relaxed);
        voice
            .velocity
            .store((100.0_f64 / 127.0).to_bits(), Ordering::Relaxed);
        voice
            .stage
            .store(EnvelopeStage::Attack as u8, Ordering::Relaxed);
        voice.key_down.store(true, Ordering::Relaxed);
        voice.zone.store(0, Ordering::Release);
        voice.processing.store(false, Ordering::Release);

        assert_eq!(sampler.active_voice_count(), 1);
        assert!(sampler.has_live_notes());
    }

    #[test]
    fn stale_scoped_note_off_cannot_release_a_reused_voice() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.note_on_scoped(60, 100, 3);
        let voice = &sampler.voices[0];
        let stale_generation = voice.generation.load(Ordering::Acquire);

        assert!(
            voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        );
        voice.note.store(61, Ordering::Relaxed);
        voice.scope.store(0x10 | 3, Ordering::Relaxed);
        voice.generation.fetch_add(1, Ordering::Relaxed);
        voice.key_down.store(true, Ordering::Release);

        assert!(!sampler.release_voice_snapshot(voice, 60, 3, stale_generation));
        assert_eq!(voice.pending_release_generation.load(Ordering::Acquire), 0);
        voice.processing.store(false, Ordering::Release);
        assert_eq!(voice.note.load(Ordering::Acquire), 61);
        assert_eq!(voice.scope.load(Ordering::Acquire), 0x10 | 3);
        assert!(voice.key_down.load(Ordering::Acquire));
    }

    #[test]
    fn busy_voice_applies_pending_release_only_to_its_generation() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("zone1_loop", 1.0);
        sampler.note_on_scoped(60, 100, 0x10 | 3);
        render(&sampler, 256);
        let voice = &sampler.voices[0];
        let generation = voice.generation.load(Ordering::Acquire);

        assert!(
            voice
                .processing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        );
        assert!(sampler.release_voice_snapshot(voice, 60, 0x10 | 3, generation));
        voice.processing.store(false, Ordering::Release);
        assert!(voice.key_down.load(Ordering::Acquire));

        render(&sampler, 1);
        assert!(!voice.key_down.load(Ordering::Acquire));
        assert_eq!(
            EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire)),
            EnvelopeStage::Release
        );
    }

    #[test]
    fn a_looping_zone_keeps_playing_past_the_end_of_its_sample() {
        let sampler = sampler_with(0, test_sample(64));
        sampler.set_parameter("gain_db", 0.0);
        sampler.set_parameter("zone1_loop", 1.0);
        // A short release keeps the test's rendering budget small; the release
        // itself is exercised by the envelope, not by its length.
        sampler.set_parameter("release_ms", 5.0);
        sampler.note_on(60, 127);
        let frames = render(&sampler, 512);
        assert!(
            peak(&frames[400..]) > 0.1,
            "a looping zone must not run out"
        );
        assert_eq!(sampler.active_voice_count(), 1);
        sampler.note_off(60);
        render(&sampler, 4_800);
        assert_eq!(
            sampler.active_voice_count(),
            0,
            "release must end even a looping voice"
        );
    }

    #[test]
    fn a_note_above_the_root_reads_the_sample_faster() {
        let slow = sampler_with(0, test_sample(4_096));
        let fast = sampler_with(0, test_sample(4_096));
        for sampler in [&slow, &fast] {
            sampler.set_parameter("gain_db", 0.0);
        }
        slow.note_on(60, 127);
        fast.note_on(72, 127);
        let frames = 1_024;
        render(&slow, frames);
        render(&fast, frames);
        // One octave up is exactly twice the step, so the ramp has travelled
        // twice as far and the voices no longer read the same value.
        let slow_frame = render(&slow, 1)[0][0];
        let fast_frame = render(&fast, 1)[0][0];
        assert!(
            fast_frame > slow_frame + 0.05,
            "an octave up must advance faster: {fast_frame} vs {slow_frame}"
        );
    }

    #[test]
    fn the_nearest_root_answers_a_note_and_ties_go_to_the_lower_zone() {
        let mut samples: [Option<PadSample>; SAMPLER_ZONE_COUNT] =
            [const { None }; SAMPLER_ZONE_COUNT];
        samples[0] = Some(test_sample(64));
        samples[1] = Some(test_sample(64));
        let sampler = Sampler::with_samples(SAMPLE_RATE, samples);
        sampler.set_parameter("zone1_root_note", 48.0);
        sampler.set_parameter("zone2_root_note", 72.0);

        assert_eq!(sampler.zone_for_note(50), Some(0));
        assert_eq!(sampler.zone_for_note(70), Some(1));
        // Exactly between the two roots: the lower zone wins, every time.
        assert_eq!(sampler.zone_for_note(60), Some(0));

        // A range shuts a zone out even when its root is nearest.
        sampler.set_parameter("zone1_high_note", 55.0);
        assert_eq!(sampler.zone_for_note(60), Some(1));
        sampler.set_parameter("zone2_low_note", 80.0);
        assert_eq!(sampler.zone_for_note(60), None);
    }

    #[test]
    fn an_empty_zone_never_answers_a_note() {
        let sampler = sampler_with(1, test_sample(64));
        // Zone 1 is empty and has the default full range; zone 2 holds the sample.
        assert_eq!(sampler.zone_for_note(60), Some(1));
    }

    #[test]
    fn voices_are_stolen_rather_than_dropped() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("zone1_loop", 1.0);
        for note in 36..36 + SAMPLER_VOICE_COUNT as u8 + 4 {
            sampler.note_on(note, 100);
        }
        assert_eq!(sampler.active_voice_count(), SAMPLER_VOICE_COUNT);
    }

    #[test]
    fn the_sustain_pedal_holds_a_released_note_until_it_lifts() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("release_ms", 5.0);
        sampler.control_change(64, 127);
        sampler.note_on(60, 127);
        sampler.note_off(60);
        render(&sampler, 4_800);
        assert_eq!(sampler.active_voice_count(), 1, "the pedal holds the note");
        sampler.control_change(64, 0);
        render(&sampler, 4_800);
        assert_eq!(sampler.active_voice_count(), 0);
    }

    #[test]
    fn sustain_held_live_sample_remains_visible_after_key_up() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("zone1_loop", 1.0);
        sampler.control_change_scoped(64, 127, 16);
        sampler.note_on_scoped(60, 127, 16);
        sampler.note_off_scoped(60, 16);

        assert!(sampler.has_live_notes());
        sampler.control_change_scoped(64, 0, 16);
        assert!(!sampler.has_live_notes());
    }

    #[test]
    fn scoped_sustain_and_all_notes_off_leave_other_sampler_scopes_held() {
        let sampler = sampler_with(0, test_sample(48_000));
        sampler.set_parameter("zone1_loop", 1.0);
        sampler.control_change_scoped(64, 127, 16);
        sampler.note_on_scoped(60, 100, 16);
        sampler.note_on_scoped(60, 100, 0);
        sampler.note_off_scoped(60, 16);

        sampler.control_change_scoped(64, 0, 0);
        sampler.control_change_scoped(123, 0, 0);
        assert!(sampler.has_live_notes());
        assert!(!sampler.voices.iter().any(|voice| {
            voice.scope.load(Ordering::Acquire) == 0 && voice.key_down.load(Ordering::Acquire)
        }));
        assert!(sampler.voices.iter().any(|voice| {
            voice.scope.load(Ordering::Acquire) == 16
                && !voice.key_down.load(Ordering::Acquire)
                && EnvelopeStage::from_u8(voice.stage.load(Ordering::Acquire))
                    != EnvelopeStage::Release
        }));

        sampler.note_off_scoped(60, 0);
        assert!(sampler.has_live_notes());
        sampler.control_change_scoped(64, 0, 16);
        assert!(!sampler.has_live_notes());
    }

    #[test]
    fn rendering_is_bit_exact_across_runs() {
        let render_once = || {
            let sampler = sampler_with(0, test_sample(512));
            sampler.set_parameter("filter_cutoff_hz", 2_000.0);
            sampler.set_parameter("filter_resonance", 0.6);
            sampler.note_on(64, 96);
            render(&sampler, 1_024)
        };
        assert_eq!(render_once(), render_once());
    }

    #[test]
    fn a_reset_sampler_is_silent_and_keeps_its_parameters() {
        let sampler = sampler_with(0, test_sample(4_096));
        sampler.set_parameter("zone1_tune", 7.0);
        sampler.note_on(60, 127);
        render(&sampler, 64);
        sampler.reset();
        assert_eq!(sampler.active_voice_count(), 0);
        assert_eq!(peak(&render(&sampler, 64)), 0.0);
        assert_eq!(sampler.parameter("zone1_tune"), Some(7.0));
    }
}
