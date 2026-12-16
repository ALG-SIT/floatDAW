//! v3.3 clip placement, extent, source content, fade, and timebase conversion.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::time::{BeatTick, SampleTime, TempoMap, TimeModelError};

/// Errors raised while constructing or editing the v3.3 clip model.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum ClipModelError {
    /// Timeline arithmetic or validation failed.
    #[error(transparent)]
    Time(#[from] TimeModelError),
    /// A sample-domain duration was negative.
    #[error("{field} must be non-negative, got {value}")]
    NegativeDuration {
        /// Name of the rejected duration field.
        field: &'static str,
        /// Rejected raw value.
        value: i64,
    },
    /// A floating-point value was non-finite.
    #[error("{field} must be finite, got {value}")]
    NonFiniteValue {
        /// Name of the rejected field.
        field: &'static str,
        /// Rejected value.
        value: f64,
    },
    /// A playback-rate value was not positive.
    #[error("stretch rate must be greater than zero, got {0}")]
    InvalidStretchRate(f64),
    /// A pitch offset exceeded the supported two-octave range.
    #[error("clip pitch must be between -24 and 24 semitones, got {0}")]
    InvalidPitch(f64),
    /// A typed MIDI value exceeded its protocol range.
    #[error("{field} must be at most {maximum}, got {value}")]
    InvalidMidiValue {
        /// Name of the rejected MIDI field.
        field: &'static str,
        /// Rejected value.
        value: u16,
        /// Inclusive maximum.
        maximum: u16,
    },
    /// Stored source and playback window cannot describe the same clip.
    #[error("invalid region edit source or repeat window")]
    InvalidRegionEdit,
    /// A sample nudge was requested for a musical placement.
    #[error("sample nudge requires an absolute clip placement")]
    SampleNudgeRequiresAbsolutePlacement,
}

/// v3.3 §1.2: stable opaque identifier for a clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ClipId(Uuid);

impl ClipId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3.3 §1.2: stable opaque identifier for source media.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct MediaId(Uuid);

impl MediaId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3.3 §1.2: clip gain in decibels.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "f64", into = "f64")]
pub struct Db(f64);

impl Db {
    /// Unity gain.
    pub const UNITY: Self = Self(0.0);

    /// Constructs a finite decibel value.
    pub fn new(value: f64) -> Result<Self, ClipModelError> {
        if !value.is_finite() {
            return Err(ClipModelError::NonFiniteValue {
                field: "gain",
                value,
            });
        }
        Ok(Self(value))
    }

    /// Returns the decibel value.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for Db {
    type Error = ClipModelError;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Db> for f64 {
    fn from(value: Db) -> Self {
        value.get()
    }
}

/// v3.3 §1.1: derived timeline behavior for a clip placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeBase {
    /// Position follows the musical grid when tempo changes.
    Musical,
    /// Position remains fixed at an absolute sample.
    AbsoluteSample,
}

/// v3.3 §1.1: a clip start whose representation cannot contradict its timebase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipPlacement {
    /// A musical-grid-relative start.
    Musical {
        /// Start tick on the project timeline.
        start: BeatTick,
    },
    /// A sample-accurate absolute start.
    Absolute {
        /// Start sample on the project timeline.
        start: SampleTime,
    },
}

impl ClipPlacement {
    /// v3.3 §1.1: derives the timebase; it is never persisted as a separate field.
    pub const fn timebase(self) -> TimeBase {
        match self {
            Self::Musical { .. } => TimeBase::Musical,
            Self::Absolute { .. } => TimeBase::AbsoluteSample,
        }
    }

    /// v3.3 §1.1: resolves this placement through the canonical Rust tempo map.
    pub fn resolve_to_sample(self, tempo_map: &TempoMap) -> SampleTime {
        match self {
            Self::Musical { start } => tempo_map.beat_to_sample(start),
            Self::Absolute { start } => start,
        }
    }

    /// Resolves the clip anchor in project musical time, including absolute placements.
    pub fn resolve_to_beat(self, tempo_map: &TempoMap) -> BeatTick {
        match self {
            Self::Musical { start } => start,
            Self::Absolute { start } => tempo_map.sample_to_beat(start),
        }
    }

    /// v3.2 §1.5: nudges an absolute placement by an integer sample delta.
    pub fn nudge_samples(&mut self, delta: i64) -> Result<(), ClipModelError> {
        let Self::Absolute { start } = self else {
            return Err(ClipModelError::SampleNudgeRequiresAbsolutePlacement);
        };
        *start = start.checked_add(delta)?;
        Ok(())
    }
}

/// v3.3 §1.2: a timeline duration independent from source duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipExtent {
    /// Duration follows musical time.
    Musical {
        /// Length in musical ticks.
        len: BeatTick,
    },
    /// Duration remains fixed in samples.
    Samples {
        /// Length in timeline samples.
        len: i64,
    },
}

impl ClipExtent {
    /// Creates a validated sample-domain timeline extent.
    pub fn samples(len: i64) -> Result<Self, ClipModelError> {
        validate_duration("clip extent", len)?;
        Ok(Self::Samples { len })
    }

    /// Validates sample-domain lengths contained by this extent.
    pub fn validate(self) -> Result<(), ClipModelError> {
        match self {
            Self::Musical { len } => len.validate().map_err(Into::into),
            Self::Samples { len } => validate_duration("clip extent", len),
        }
    }
}

/// v3.3 §3: duration value shared by fades and future range-bearing models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum DurationValue {
    /// Length in musical ticks.
    Musical(BeatTick),
    /// Length in samples.
    Samples(i64),
}

impl DurationValue {
    /// Creates a validated sample-domain duration.
    pub fn samples(len: i64) -> Result<Self, ClipModelError> {
        validate_duration("duration", len)?;
        Ok(Self::Samples(len))
    }

    /// Validates sample-domain lengths contained by this duration.
    pub fn validate(self) -> Result<(), ClipModelError> {
        match self {
            Self::Musical(len) => len.validate().map_err(Into::into),
            Self::Samples(len) => validate_duration("duration", len),
        }
    }
}

/// v3.3 §3: supported fade shapes for persisted clip fades.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    /// Linear amplitude interpolation.
    #[default]
    Linear,
    /// Equal-power interpolation suitable for overlap-style fades.
    EqualPower,
}

/// v3.3 §3: one clip-edge fade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Fade {
    /// Fade duration in its explicit domain.
    pub len: DurationValue,
    /// Fade interpolation shape.
    pub curve: FadeCurve,
}

impl Fade {
    /// Creates and validates a fade.
    pub fn new(len: DurationValue, curve: FadeCurve) -> Result<Self, ClipModelError> {
        len.validate()?;
        Ok(Self { len, curve })
    }

    /// Validates the fade duration.
    pub fn validate(self) -> Result<(), ClipModelError> {
        self.len.validate()
    }
}

/// v3.3 §3: optional fades at both clip edges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClipFades {
    /// Optional fade from silence at the clip start.
    pub fade_in: Option<Fade>,
    /// Optional fade to silence at the clip end.
    pub fade_out: Option<Fade>,
}

impl ClipFades {
    /// Validates both optional fades.
    pub fn validate(self) -> Result<(), ClipModelError> {
        if let Some(fade) = self.fade_in {
            fade.validate()?;
        }
        if let Some(fade) = self.fade_out {
            fade.validate()?;
        }
        Ok(())
    }
}

/// v3.3 §1.2: relationship between source duration and timeline duration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum StretchMode {
    /// Source plays at its native rate.
    None,
    /// Source duration is multiplied by an explicit positive factor with pitch preserved.
    Rate(f64),
    /// Source is stretched to a musical timeline extent.
    FitMusicalLength,
}

impl StretchMode {
    /// Creates a validated explicit playback-rate mode.
    pub fn rate(value: f64) -> Result<Self, ClipModelError> {
        let mode = Self::Rate(value);
        mode.validate()?;
        Ok(mode)
    }

    /// Validates finite, positive explicit playback rates.
    pub fn validate(self) -> Result<(), ClipModelError> {
        if let Self::Rate(rate) = self {
            if !rate.is_finite() {
                return Err(ClipModelError::NonFiniteValue {
                    field: "stretch rate",
                    value: rate,
                });
            }
            if rate <= 0.0 {
                return Err(ClipModelError::InvalidStretchRate(rate));
            }
        }
        Ok(())
    }
}

/// v3.3 §1.2: sample-domain source reference for audio content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AudioClipContent {
    /// Referenced media asset.
    pub media_id: MediaId,
    /// Source offset in media/proxy samples, never musical time.
    pub source_start: SampleTime,
    /// Source length in media/proxy samples, independent from timeline extent.
    pub source_len: i64,
    /// Explicit source-to-timeline stretch behavior.
    pub stretch: StretchMode,
    /// Pitch offset in semitones; fractional values represent cents.
    #[serde(default)]
    pub pitch_semitones: f64,
    /// Whether source material repeats when the timeline extent exceeds one source pass.
    #[serde(default)]
    pub looped: bool,
}

impl AudioClipContent {
    /// Creates and validates sample-domain audio source content.
    pub fn new(
        media_id: MediaId,
        source_start: SampleTime,
        source_len: i64,
        stretch: StretchMode,
    ) -> Result<Self, ClipModelError> {
        let content = Self {
            media_id,
            source_start,
            source_len,
            stretch,
            pitch_semitones: 0.0,
            looped: false,
        };
        content.validate()?;
        Ok(content)
    }

    /// Validates source length and stretch settings.
    pub fn validate(&self) -> Result<(), ClipModelError> {
        self.source_start.validate()?;
        validate_duration("audio source length", self.source_len)?;
        if !self.pitch_semitones.is_finite() {
            return Err(ClipModelError::NonFiniteValue {
                field: "clip pitch",
                value: self.pitch_semitones,
            });
        }
        if !(-24.0..=24.0).contains(&self.pitch_semitones) {
            return Err(ClipModelError::InvalidPitch(self.pitch_semitones));
        }
        self.stretch.validate()
    }
}

/// v3.3 §1.2: one clip-local MIDI note in musical time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Note {
    /// Note-on position relative to the MIDI content.
    pub start: BeatTick,
    /// Note duration in musical ticks.
    pub len: BeatTick,
    /// MIDI key number.
    pub key: u8,
    /// MIDI note-on velocity.
    pub velocity: u8,
    /// MIDI channel in `0..=15`. Defaults to channel 0.
    #[serde(default)]
    pub channel: u8,
}

impl Note {
    /// Constructs a note on default channel 0.
    pub const fn new(start: BeatTick, len: BeatTick, key: u8, velocity: u8) -> Self {
        Self {
            start,
            len,
            key,
            velocity,
            channel: 0,
        }
    }

    /// Constructs a note with an explicit MIDI channel in `0..=15`.
    pub const fn with_channel(
        start: BeatTick,
        len: BeatTick,
        key: u8,
        velocity: u8,
        channel: u8,
    ) -> Self {
        Self {
            start,
            len,
            key,
            velocity,
            channel,
        }
    }

    /// Validates note position, length, and channel.
    pub fn validate(self) -> Result<(), ClipModelError> {
        self.start.validate()?;
        self.len.validate()?;
        if self.channel > 15 {
            return Err(ClipModelError::InvalidMidiValue {
                field: "MIDI channel",
                value: u16::from(self.channel),
                maximum: 15,
            });
        }
        Ok(())
    }
}

/// Control changes that set MIDI pitch-bend sensitivity (RPN 0) and deselect it.
pub const fn pitch_bend_range_rpn(semitones: u8) -> [(u8, u8); 6] {
    [
        (101, 0),
        (100, 0),
        (6, semitones),
        (38, 0),
        (101, 127),
        (100, 127),
    ]
}

/// One non-note MIDI expression event stored in a MIDI clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MidiEventKind {
    /// Fourteen-bit pitch bend in `0..=16383`, with 8192 as the center position.
    PitchBend {
        /// Fourteen-bit bend value.
        value: u16,
    },
    /// Seven-bit MIDI control change.
    ControlChange {
        /// Seven-bit controller number.
        controller: u8,
        /// Seven-bit controller value.
        value: u8,
    },
    /// Seven-bit MIDI channel pressure.
    ChannelPressure {
        /// Seven-bit pressure value.
        value: u8,
    },
    /// Seven-bit MIDI program change in `0..=127`.
    ProgramChange {
        /// Seven-bit program number.
        program: u8,
    },
}

impl MidiEventKind {
    /// Validates the typed MIDI value ranges.
    pub fn validate(self) -> Result<(), ClipModelError> {
        match self {
            Self::PitchBend { value } if value > 16_383 => Err(ClipModelError::InvalidMidiValue {
                field: "pitch bend",
                value,
                maximum: 16_383,
            }),
            Self::ControlChange { controller, .. } if controller > 127 => {
                Err(ClipModelError::InvalidMidiValue {
                    field: "MIDI controller",
                    value: u16::from(controller),
                    maximum: 127,
                })
            }
            Self::ControlChange { value, .. } | Self::ChannelPressure { value } if value > 127 => {
                Err(ClipModelError::InvalidMidiValue {
                    field: "MIDI controller value",
                    value: u16::from(value),
                    maximum: 127,
                })
            }
            Self::ProgramChange { program } if program > 127 => {
                Err(ClipModelError::InvalidMidiValue {
                    field: "MIDI program change",
                    value: u16::from(program),
                    maximum: 127,
                })
            }
            _ => Ok(()),
        }
    }

    /// Replaces this event's editable value while retaining its event type.
    pub fn with_value(self, value: u16) -> Result<Self, ClipModelError> {
        let updated = match self {
            Self::PitchBend { .. } => Self::PitchBend { value },
            Self::ControlChange { controller, .. } if value <= 127 => Self::ControlChange {
                controller,
                value: value as u8,
            },
            Self::ChannelPressure { .. } if value <= 127 => {
                Self::ChannelPressure { value: value as u8 }
            }
            Self::ProgramChange { .. } if value <= 127 => Self::ProgramChange {
                program: value as u8,
            },
            Self::ControlChange { .. } | Self::ChannelPressure { .. } => {
                return Err(ClipModelError::InvalidMidiValue {
                    field: "MIDI controller value",
                    value,
                    maximum: 127,
                });
            }
            Self::ProgramChange { .. } => {
                return Err(ClipModelError::InvalidMidiValue {
                    field: "MIDI program change",
                    value,
                    maximum: 127,
                });
            }
        };
        updated.validate()?;
        Ok(updated)
    }

    /// Returns the editable numeric value regardless of event type.
    pub const fn value(self) -> u16 {
        match self {
            Self::PitchBend { value } => value,
            Self::ControlChange { value, .. } | Self::ChannelPressure { value } => value as u16,
            Self::ProgramChange { program } => program as u16,
        }
    }
}

/// One clip-local non-note MIDI event in musical time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MidiEvent {
    /// Event position relative to the MIDI content.
    pub at: BeatTick,
    /// Typed MIDI event payload.
    pub kind: MidiEventKind,
    /// MIDI channel in `0..=15`. Defaults to channel 0.
    #[serde(default)]
    pub channel: u8,
}

impl MidiEvent {
    /// Constructs an event on default channel 0.
    pub const fn new(at: BeatTick, kind: MidiEventKind) -> Self {
        Self {
            at,
            kind,
            channel: 0,
        }
    }

    /// Constructs an event with an explicit MIDI channel in `0..=15`.
    pub const fn with_channel(at: BeatTick, kind: MidiEventKind, channel: u8) -> Self {
        Self { at, kind, channel }
    }

    /// Validates the position, channel, and typed value range.
    pub fn validate(self) -> Result<(), ClipModelError> {
        self.at.validate()?;
        if self.channel > 15 {
            return Err(ClipModelError::InvalidMidiValue {
                field: "MIDI channel",
                value: u16::from(self.channel),
                maximum: 15,
            });
        }
        self.kind.validate()
    }
}

/// v3.3 §1.2: clip-local MIDI content whose times are all musical.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MidiClipContent {
    /// Clip-local musical notes.
    pub notes: Vec<Note>,
    /// Clip-local controller and expression events.
    #[serde(default)]
    pub events: Vec<MidiEvent>,
    /// Musical offset into the MIDI content.
    pub local_start: BeatTick,
    /// Musical length of the MIDI content.
    pub local_len: BeatTick,
}

impl MidiClipContent {
    /// Projects a clip-local MIDI position relative to its source offset.
    /// Playback does not clip these positions to the clip extent.
    pub fn timeline_tick(
        &self,
        clip_start: BeatTick,
        local: BeatTick,
    ) -> Result<BeatTick, TimeModelError> {
        let relative = local
            .get()
            .checked_sub(self.local_start.get())
            .ok_or(TimeModelError::ArithmeticOverflow { kind: "BeatTick" })?;
        clip_start.checked_add(relative)
    }

    /// Returns a playable note's timeline bounds, before sample or file quantization.
    pub fn timeline_note(
        &self,
        clip_start: BeatTick,
        note: &Note,
    ) -> Result<Option<(BeatTick, BeatTick)>, TimeModelError> {
        if note.velocity == 0 || note.len == BeatTick::ZERO {
            return Ok(None);
        }
        let start = self.timeline_tick(clip_start, note.start)?;
        Ok(Some((start, start.checked_add(note.len.get())?)))
    }

    /// Validates notes, events, and musical bounds.
    pub fn validate(&self) -> Result<(), ClipModelError> {
        self.local_start.validate()?;
        self.local_len.validate()?;
        for note in &self.notes {
            note.validate()?;
        }
        for event in &self.events {
            event.validate()?;
        }
        Ok(())
    }
}

/// v3.3 §1.2: source content separated from timeline placement and extent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ClipContent {
    /// Audio media whose source range is always sample-domain.
    Audio(AudioClipContent),
    /// MIDI data whose local events are musical-domain.
    Midi(MidiClipContent),
}

impl ClipContent {
    /// Validates content-specific invariants.
    pub fn validate(&self) -> Result<(), ClipModelError> {
        match self {
            Self::Audio(audio) => audio.validate(),
            Self::Midi(midi) => midi.validate(),
        }
    }
}

// Only edge-edited clips carry this backing store. `Clip.content` stays the
// playable projection consumed by the piano roll, graph and SMF exporter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RegionEdit {
    pub source: ClipContent,
    pub source_extent: i64,
    // Signed: MIDI can grow into silence before its original first beat.
    pub offset: i64,
    pub cycle: Option<RegionCycle>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct RegionCycle {
    pub start: i64,
    pub period: i64,
    pub end: i64,
    // Rendered frames, independent of the tick grid used for edge previews.
    // Extending left after a move can advance backwards past frame zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_offset: Option<i64>,
}

/// Edge-preview information in the same units as the clip extent. Never
/// includes hidden MIDI or another copy of the audio source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RegionWindow {
    /// Duration of one complete repeat, if selected by the repeat handle.
    pub period: Option<i64>,
    /// Distance from the first repeat to the current left edge.
    pub offset: i64,
    /// Additional source available before an audio region, or unlimited for MIDI.
    pub extend_left: Option<i64>,
    /// Maximum normal length at the current left edge, or unlimited for MIDI.
    pub max_length: Option<i64>,
}

/// v3.3 §1.2: complete clip model with timeline and source domains kept separate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Clip {
    /// Stable clip identifier.
    pub id: ClipId,
    /// Timeline start and its type-safe timebase.
    pub placement: ClipPlacement,
    /// Timeline duration, independent from source duration.
    pub extent: ClipExtent,
    /// Audio or MIDI source content.
    pub content: ClipContent,
    /// Optional edge fades with explicit duration domains.
    pub fades: ClipFades,
    /// Clip gain in decibels.
    pub gain: Db,
    /// Whether the clip is muted.
    #[serde(default)]
    pub muted: bool,
    /// Optional color code in #RRGGBB format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Whether the audio playback is reversed.
    #[serde(default)]
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) region_edit: Option<Box<RegionEdit>>,
}

impl Clip {
    /// Creates a validated clip.
    pub fn new(
        id: ClipId,
        placement: ClipPlacement,
        extent: ClipExtent,
        content: ClipContent,
        fades: ClipFades,
        gain: Db,
    ) -> Result<Self, ClipModelError> {
        let clip = Self {
            id,
            placement,
            extent,
            content,
            fades,
            gain,
            muted: false,
            color: None,
            reversed: false,
            region_edit: None,
        };
        clip.validate()?;
        Ok(clip)
    }

    /// Rendered offset for a source-sized loop with musical bounds. Older
    /// windows stored only ticks: resolve those at the pre-edit placement.
    pub fn source_loop_frames(&self, tempo: &TempoMap) -> Result<Option<i64>, TimeModelError> {
        let Some(edit) = self.region_edit.as_deref() else {
            return Ok(None);
        };
        let Some(cycle) = edit.cycle else {
            return Ok(None);
        };
        if !matches!(self.extent, ClipExtent::Musical { .. })
            || !matches!(&edit.source, ClipContent::Audio(a) if a.looped && a.stretch != StretchMode::FitMusicalLength)
        {
            return Ok(None);
        }
        if let Some(frames) = cycle.frame_offset {
            return Ok(Some(frames));
        }
        let offset = edit.offset.saturating_sub(cycle.start);
        let origin = self
            .placement
            .resolve_to_beat(tempo)
            .get()
            .checked_sub(offset)
            .ok_or(TimeModelError::ArithmeticOverflow {
                kind: "loop origin",
            })?;
        let start = self.placement.resolve_to_sample(tempo);
        let frames = if origin < 0 {
            let initial = TempoMap::constant(tempo.sample_rate(), tempo.segments()[0].bpm())?;
            start
                .checked_add(initial.beat_to_sample(BeatTick::new(-origin)?).get())?
                .get()
        } else {
            start.get() - tempo.beat_to_sample(BeatTick::new(origin)?).get()
        };
        Ok(Some(frames))
    }

    /// Returns source bounds and the original repeat grid for edge previews.
    pub fn region_window(&self) -> Option<RegionWindow> {
        let edit = self.region_edit.as_deref()?;
        let audio = matches!(self.content, ClipContent::Audio(_));
        let offset = edit
            .offset
            .saturating_sub(edit.cycle.map_or(0, |c| c.start));
        Some(RegionWindow {
            period: edit.cycle.map(|c| c.period),
            offset,
            extend_left: audio.then_some(offset),
            max_length: matches!(&edit.source, ClipContent::Audio(a) if !a.looped).then(|| {
                edit.cycle
                    .map_or(edit.source_extent, |c| c.end)
                    .saturating_sub(edit.offset)
            }),
        })
    }

    /// Resolves the visual end of this clip in project musical time.
    pub fn end_beat(&self, tempo: &TempoMap) -> Result<BeatTick, TimeModelError> {
        match self.extent {
            ClipExtent::Musical { len } => {
                self.placement.resolve_to_beat(tempo).checked_add(len.get())
            }
            ClipExtent::Samples { len } => {
                Ok(tempo.sample_to_beat(self.placement.resolve_to_sample(tempo).checked_add(len)?))
            }
        }
    }

    fn valid_audio_cycle(
        &self,
        edit: &RegionEdit,
        cycle: RegionCycle,
        audio: &AudioClipContent,
        source: &AudioClipContent,
    ) -> bool {
        // The complete pass must fit the original window even if the visible
        // clip ends partway through it. Only legacy loops have an open end.
        let len = match self.extent {
            ClipExtent::Samples { len } => len,
            ClipExtent::Musical { len } => len.get(),
        };
        let Some(end) = edit.offset.checked_add(len) else {
            return false;
        };
        let Some(pass_end) = cycle.start.checked_add(cycle.period) else {
            return false;
        };
        if cycle.start < 0
            || edit.offset < cycle.start
            || pass_end > edit.source_extent
            || (!source.looped && cycle.end < end.max(pass_end))
            || !audio.looped
            || audio.stretch != source.stretch
            || audio.source_len == 0
        {
            return false;
        }
        // Ticks and stretched durations are not source frame counts. Validate
        // containment in both domains without re-rounding resampled offsets.
        let Some(source_end) = source.source_start.get().checked_add(source.source_len) else {
            return false;
        };
        let native = matches!(self.extent, ClipExtent::Samples { .. })
            && source.stretch == StretchMode::None;
        audio.source_start >= source.source_start
            && audio
                .source_start
                .get()
                .checked_add(audio.source_len)
                .is_some_and(|end| end <= source_end)
            && (!native
                || (edit.source_extent == source.source_len && cycle.period == audio.source_len))
    }

    /// Validates all duration, source, fade, and gain invariants.
    pub fn validate(&self) -> Result<(), ClipModelError> {
        self.extent.validate()?;
        self.content.validate()?;
        if let Some(edit) = self.region_edit.as_deref() {
            edit.source.validate()?;
            if edit.source_extent < 0
                || edit.cycle.is_some_and(|cycle| {
                    cycle.period <= 0
                        || cycle.end <= cycle.start
                        || cycle.start.checked_add(cycle.period).is_none()
                })
                || !match (&self.content, &edit.source) {
                    (ClipContent::Midi(_), ClipContent::Midi(_)) => true,
                    (ClipContent::Audio(audio), ClipContent::Audio(source)) => {
                        edit.offset >= 0
                            && audio.media_id == source.media_id
                            && edit.cycle.is_none_or(|cycle| {
                                self.valid_audio_cycle(edit, cycle, audio, source)
                            })
                    }
                    _ => false,
                }
            {
                return Err(ClipModelError::InvalidRegionEdit);
            }
        }
        self.fades.validate()?;
        Db::new(self.gain.get())?;
        Ok(())
    }
}

/// v3.3 §2: structured result of changing one clip's placement timebase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipTimebaseDiff {
    /// Clip that was changed.
    pub clip: ClipId,
    /// Placement before conversion.
    pub old_placement: ClipPlacement,
    /// Placement after conversion.
    pub new_placement: ClipPlacement,
    /// For Absolute→Musical, `old_sample - new_resolved_sample`; otherwise zero.
    pub quantize_error_samples: i64,
}

/// v3.3 §2: changes a clip timebase and returns the exact placement diff.
///
/// Musical→Absolute preserves the resolved sample exactly. Absolute→Musical
/// quantizes to the nearest tick. Its residual convention guarantees:
/// `original_sample == new_placement.resolve_to_sample(map) + quantize_error_samples`.
pub fn set_clip_timebase(
    clip: &mut Clip,
    target: TimeBase,
    tempo_map: &TempoMap,
) -> SetClipTimebaseDiff {
    let old_placement = clip.placement;
    let new_placement = match (old_placement, target) {
        (ClipPlacement::Musical { .. }, TimeBase::Musical)
        | (ClipPlacement::Absolute { .. }, TimeBase::AbsoluteSample) => old_placement,
        (ClipPlacement::Musical { start }, TimeBase::AbsoluteSample) => ClipPlacement::Absolute {
            start: tempo_map.beat_to_sample(start),
        },
        (ClipPlacement::Absolute { start }, TimeBase::Musical) => ClipPlacement::Musical {
            start: tempo_map.sample_to_beat(start),
        },
    };

    let quantize_error_samples = match (old_placement, new_placement) {
        (ClipPlacement::Absolute { start: old }, ClipPlacement::Musical { .. }) => {
            old.get() - new_placement.resolve_to_sample(tempo_map).get()
        }
        _ => 0,
    };

    clip.placement = new_placement;
    SetClipTimebaseDiff {
        clip: clip.id,
        old_placement,
        new_placement,
        quantize_error_samples,
    }
}

fn validate_duration(field: &'static str, value: i64) -> Result<(), ClipModelError> {
    if value < 0 {
        return Err(ClipModelError::NegativeDuration { field, value });
    }
    Ok(())
}
