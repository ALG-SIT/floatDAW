//! v3 §3.1 Phase 0 project state with copy-on-write structural sharing.

use std::collections::BTreeMap;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    Clip, ClipContent, ClipExtent, ClipId, ClipModelError, ClipPlacement, Db, DurationValue,
    MediaId, SampleTime, TempoMap, TimeModelError,
};

/// Errors raised while constructing or validating v3 §3.1 project state.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum ProjectError {
    /// Pitch bend sensitivity must fit the supported MIDI semitone range.
    #[error("pitch bend range must be between 1 and 24 semitones, got {0}")]
    InvalidPitchBendRange(u8),
    /// Track group structure or references are invalid.
    #[error("invalid track group")]
    InvalidTrackGroup,
    /// Key signatures or chord events are invalid.
    #[error(transparent)]
    Harmony(#[from] crate::HarmonyError),
    /// The project sample rate was zero.
    #[error("project sample rate must be greater than zero")]
    ZeroSampleRate,
    /// The project and tempo-map sample rates differed.
    #[error(
        "project sample rate {project_sample_rate} does not match tempo-map sample rate {tempo_sample_rate}"
    )]
    TempoMapSampleRateMismatch {
        /// Sample rate declared by project metadata.
        project_sample_rate: u32,
        /// Sample rate used by the tempo map.
        tempo_sample_rate: u32,
    },
    /// A meter-change identifier was already present.
    #[error("meter change {0:?} already exists")]
    DuplicateMeterChange(MeterChangeId),
    /// A referenced meter change did not exist.
    #[error("meter change {0:?} was not found")]
    MeterChangeNotFound(MeterChangeId),
    /// Two meter changes cannot occupy the same musical position.
    #[error("a meter change already exists at beat tick {0}")]
    DuplicateMeterPosition(i64),
    /// The mandatory meter change at musical origin cannot be moved or removed.
    #[error("the meter change at beat 0 cannot be moved or deleted")]
    CannotMoveOrDeleteInitialMeter,
    /// A meter map contained no segments.
    #[error("meter map must contain at least one segment")]
    EmptyMeterMap,
    /// The first meter segment was not anchored at musical origin.
    #[error("meter map must start at beat 0")]
    MeterMapMustStartAtZero,
    /// Meter segment anchors were not strictly increasing.
    #[error("meter segment {index} does not have a strictly increasing beat anchor")]
    MeterSegmentsNotOrdered {
        /// Index of the invalid segment.
        index: usize,
    },
    /// A time signature was invalid.
    #[error("invalid time signature {numerator}/{denominator}")]
    InvalidTimeSignature {
        /// Beats in one measure.
        numerator: u8,
        /// Beat-note denominator.
        denominator: u8,
    },
    /// Explicit groups did not partition the beats of the bar.
    #[error("beat groups must be positive and sum to the numerator (at most 32 beats)")]
    InvalidBeatGroups,
    /// A pan value was non-finite or outside the normalized range.
    #[error("pan must be finite and in [-1, 1], got {0}")]
    InvalidPan(f64),
    /// Two tracks had the same identifier.
    #[error("duplicate track id {0:?}")]
    DuplicateTrackId(TrackId),
    /// Two clips had the same identifier.
    #[error("duplicate clip id {0:?}")]
    DuplicateClipId(ClipId),
    /// Two media assets had the same identifier.
    #[error("duplicate media id {0:?}")]
    DuplicateMediaId(MediaId),
    /// Two creative intents had the same identifier.
    #[error("duplicate creative intent id {0:?}")]
    DuplicateCreativeIntentId(CreativeIntentId),
    /// Two markers had the same identifier.
    #[error("duplicate marker id {0:?}")]
    DuplicateMarkerId(MarkerId),
    /// A creative intent referenced a missing track.
    #[error("creative intent references missing track {0:?}")]
    MissingIntentTrack(TrackId),
    /// A creative intent section range was empty or inverted.
    #[error("creative intent section must have start_sample < end_sample")]
    InvalidIntentSection,
    /// An enabled project loop had an empty or inverted sample range.
    #[error("enabled project loop must have loop_start < loop_end")]
    InvalidLoopRegion,
    /// More than one master track was present.
    #[error("a project may contain at most one master track")]
    MultipleMasterTracks,
    /// The mixer referenced a missing or non-master track.
    #[error("mixer master track {0:?} is missing or is not a master track")]
    InvalidMixerMaster(TrackId),
    /// A clip was placed on an incompatible track kind.
    #[error("clip {clip:?} is incompatible with track kind {track_kind:?}")]
    IncompatibleClipTrack {
        /// Rejected clip.
        clip: ClipId,
        /// Track kind that rejected the clip.
        track_kind: TrackKind,
    },
    /// An audio clip referenced media outside the project pool.
    #[error("clip {clip:?} references missing media {media:?}")]
    MissingMedia {
        /// Clip with the invalid reference.
        clip: ClipId,
        /// Missing media asset.
        media: MediaId,
    },
    /// ADR-0090: a plug-in instance referenced media outside the project pool.
    #[error("effect {instance:?} slot {slot} references missing media {media:?}")]
    MissingPluginMedia {
        /// Instance with the invalid reference.
        instance: InstanceId,
        /// Slot carrying the invalid reference.
        slot: usize,
        /// Missing media asset.
        media: MediaId,
    },
    /// A MIDI clip used a non-musical placement or extent.
    #[error("MIDI clip {0:?} must use musical placement and extent")]
    InvalidMidiTimeDomain(ClipId),
    /// A nested clip invariant failed.
    #[error(transparent)]
    Clip(#[from] ClipModelError),
    /// A nested time invariant failed.
    #[error(transparent)]
    Time(#[from] TimeModelError),
}

/// Project-level cycle playback range in absolute timeline samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoopRegion {
    loop_enabled: bool,
    loop_start: u64,
    loop_end: u64,
}

impl LoopRegion {
    /// Creates a validated project cycle range.
    pub fn new(loop_enabled: bool, loop_start: u64, loop_end: u64) -> Result<Self, ProjectError> {
        if loop_enabled && loop_start >= loop_end {
            return Err(ProjectError::InvalidLoopRegion);
        }
        Ok(Self {
            loop_enabled,
            loop_start,
            loop_end,
        })
    }

    /// Returns whether cycle playback is enabled.
    pub const fn enabled(self) -> bool {
        self.loop_enabled
    }

    /// Returns the inclusive cycle start sample.
    pub const fn start(self) -> u64 {
        self.loop_start
    }

    /// Returns the exclusive cycle end sample.
    pub const fn end(self) -> u64 {
        self.loop_end
    }
}

/// stable opaque identifier for a marker.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct MarkerId(uuid::Uuid);

impl MarkerId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: uuid::Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> uuid::Uuid {
        self.0
    }
}

/// Project-level marker entity.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct Marker {
    /// Stable marker identifier.
    pub id: MarkerId,
    /// User-visible name.
    pub name: String,
    /// Timeline position with timebase support.
    pub position: ClipPlacement,
}

/// v3 §3.1: stable opaque project identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(Uuid);

impl ProjectId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3 §3.1: stable opaque track identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct TrackId(Uuid);

/// Reasons a selection cannot be used to create a track group.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum TrackGroupSelectionError {
    /// A group needs at least two distinct tracks.
    #[error("a track group requires at least two tracks")]
    TooFewTracks,
    /// The selection contains the same track more than once.
    #[error("duplicate track in group selection: {0:?}")]
    DuplicateTrack(TrackId),
    /// A selected track does not exist in the project.
    #[error("track in group selection does not exist: {0:?}")]
    MissingTrack(TrackId),
    /// The master cannot be placed inside a group.
    #[error("the master track cannot be grouped")]
    MasterTrack,
    /// Bus tracks cannot be placed inside a group.
    #[error("a bus track cannot be grouped")]
    BusTrack,
}

impl TrackId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3 §3.1: stable opaque effect-instance placeholder identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct InstanceId(Uuid);

impl InstanceId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3 §3.1: stable opaque automation-lane placeholder identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AutomationLaneId(Uuid);

impl AutomationLaneId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// Phase 3.5: stable opaque creative-intent identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CreativeIntentId(Uuid);

impl CreativeIntentId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// v3 §3.1: project meter and optional within-bar beat groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "TimeSignatureRepr", into = "TimeSignatureRepr")]
#[schemars(with = "TimeSignatureRepr")]
pub struct TimeSignature {
    numerator: u8,
    denominator: u8,
    // Bit 0 distinguishes explicit grouping from the ungrouped default; the
    // other set bits mark starts of groups, in denominator-note units.
    group_starts: u32,
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct TimeSignatureRepr {
    numerator: u8,
    denominator: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    beat_groups: Vec<u8>,
}

impl TryFrom<TimeSignatureRepr> for TimeSignature {
    type Error = ProjectError;

    fn try_from(value: TimeSignatureRepr) -> Result<Self, Self::Error> {
        Self::with_beat_groups(value.numerator, value.denominator, &value.beat_groups)
    }
}

impl From<TimeSignature> for TimeSignatureRepr {
    fn from(value: TimeSignature) -> Self {
        let mut beat_groups = Vec::new();
        if value.group_starts != 0 {
            let mut start = 0;
            for beat in 1..value.numerator {
                if value.is_group_start(beat) {
                    beat_groups.push(beat - start);
                    start = beat;
                }
            }
            beat_groups.push(value.numerator - start);
        }
        Self {
            numerator: value.numerator,
            denominator: value.denominator,
            beat_groups,
        }
    }
}

/// Stable opaque identifier for one editable meter change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct MeterChangeId(Uuid);

impl MeterChangeId {
    /// Creates an identifier from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

fn initial_meter_id() -> MeterChangeId {
    MeterChangeId::from_uuid(Uuid::nil())
}

/// One anchored section of a project meter map.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MeterSegment {
    id: MeterChangeId,
    start_beat: crate::BeatTick,
    time_signature: TimeSignature,
}

impl MeterSegment {
    /// Creates a meter segment with a deterministic legacy identifier.
    pub fn new(
        start_beat: crate::BeatTick,
        time_signature: TimeSignature,
    ) -> Result<Self, ProjectError> {
        Self::with_id(
            if start_beat == crate::BeatTick::ZERO {
                initial_meter_id()
            } else {
                MeterChangeId::from_uuid(Uuid::from_u128(start_beat.get() as u128))
            },
            start_beat,
            time_signature,
        )
    }

    /// Creates a meter segment with an explicit stable edit identifier.
    pub fn with_id(
        id: MeterChangeId,
        start_beat: crate::BeatTick,
        time_signature: TimeSignature,
    ) -> Result<Self, ProjectError> {
        start_beat.validate()?;
        Ok(Self {
            id,
            start_beat,
            time_signature,
        })
    }

    /// Returns the stable meter-change identifier.
    pub const fn id(&self) -> MeterChangeId {
        self.id
    }

    /// Returns the segment's musical anchor.
    pub const fn start_beat(&self) -> crate::BeatTick {
        self.start_beat
    }

    /// Returns the meter active from this segment onward.
    pub const fn time_signature(&self) -> TimeSignature {
        self.time_signature
    }
}

#[derive(Deserialize)]
struct MeterSegmentRepr {
    id: MeterChangeId,
    start_beat: crate::BeatTick,
    time_signature: TimeSignature,
}

impl<'de> Deserialize<'de> for MeterSegment {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let repr = MeterSegmentRepr::deserialize(deserializer)?;
        Self::with_id(repr.id, repr.start_beat, repr.time_signature)
            .map_err(serde::de::Error::custom)
    }
}

/// One bar-or-beat grid line resolved from a meter map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeterGridLine {
    position: crate::BeatTick,
    bar: bool,
    group: bool,
}

impl MeterGridLine {
    /// Returns the musical position of the grid line.
    pub const fn position(self) -> crate::BeatTick {
        self.position
    }

    /// Returns whether this line starts a bar.
    pub const fn is_bar(self) -> bool {
        self.bar
    }

    /// Returns whether this line starts an explicit group inside the bar.
    pub const fn is_group(self) -> bool {
        self.group
    }
}

/// Ordered step changes for the project meter.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MeterMap {
    segments: Vec<MeterSegment>,
}

impl MeterMap {
    /// Creates and validates an anchored meter map.
    pub fn new(segments: Vec<MeterSegment>) -> Result<Self, ProjectError> {
        let Some(first) = segments.first() else {
            return Err(ProjectError::EmptyMeterMap);
        };
        if first.start_beat != crate::BeatTick::ZERO {
            return Err(ProjectError::MeterMapMustStartAtZero);
        }
        for (index, segment) in segments.iter().enumerate() {
            MeterSegment::with_id(segment.id, segment.start_beat, segment.time_signature)?;
            if segments[..index]
                .iter()
                .any(|candidate| candidate.id == segment.id)
            {
                return Err(ProjectError::DuplicateMeterChange(segment.id));
            }
        }
        for (index, pair) in segments.windows(2).enumerate() {
            if pair[1].start_beat <= pair[0].start_beat {
                return Err(ProjectError::MeterSegmentsNotOrdered { index: index + 1 });
            }
        }
        Ok(Self { segments })
    }

    /// Creates a one-segment constant meter map.
    pub fn constant(time_signature: TimeSignature) -> Result<Self, ProjectError> {
        Self::new(vec![MeterSegment::with_id(
            initial_meter_id(),
            crate::BeatTick::ZERO,
            time_signature,
        )?])
    }

    /// Returns the anchored segments in ascending musical order.
    pub fn segments(&self) -> &[MeterSegment] {
        &self.segments
    }

    /// Returns the meter active at a musical position.
    pub fn time_signature_at(&self, position: crate::BeatTick) -> TimeSignature {
        self.segment_containing(position).time_signature
    }

    /// Returns the one-based bar and beat, and zero-based tick within the beat.
    /// A meter change starts a new bar even when it cuts the prior bar short.
    pub fn bar_beat_tick_at(&self, position: crate::BeatTick) -> (u64, u64, u64) {
        let index = self.segment_index_at(position);
        let preceding_bars: u64 = self.segments[..=index]
            .windows(2)
            .map(|pair| {
                let elapsed = (pair[1].start_beat.get() - pair[0].start_beat.get()) as u64;
                elapsed.div_ceil(pair[0].time_signature.ticks_per_bar() as u64)
            })
            .sum();
        let segment = &self.segments[index];
        let elapsed = position.get() - segment.start_beat.get();
        let beat_ticks = segment.time_signature.ticks_per_beat();
        let bar_ticks = segment.time_signature.ticks_per_bar();
        (
            preceding_bars + (elapsed / bar_ticks) as u64 + 1,
            (elapsed % bar_ticks / beat_ticks) as u64 + 1,
            (elapsed % beat_ticks) as u64,
        )
    }

    /// Adds one identified step meter change.
    pub fn add_change(
        &self,
        id: MeterChangeId,
        position: crate::BeatTick,
        time_signature: TimeSignature,
    ) -> Result<Self, ProjectError> {
        if self.segments.iter().any(|segment| segment.id == id) {
            return Err(ProjectError::DuplicateMeterChange(id));
        }
        if self
            .segments
            .iter()
            .any(|segment| segment.start_beat == position)
        {
            return Err(ProjectError::DuplicateMeterPosition(position.get()));
        }
        let mut changes = self.editable_changes();
        changes.push((id, position, time_signature));
        Self::from_changes(changes)
    }

    /// Moves one existing non-origin meter change.
    pub fn move_change(
        &self,
        id: MeterChangeId,
        position: crate::BeatTick,
    ) -> Result<Self, ProjectError> {
        let mut changes = self.editable_changes();
        let Some(index) = changes.iter().position(|change| change.0 == id) else {
            return Err(ProjectError::MeterChangeNotFound(id));
        };
        if changes[index].1 == crate::BeatTick::ZERO {
            return Err(ProjectError::CannotMoveOrDeleteInitialMeter);
        }
        if changes
            .iter()
            .enumerate()
            .any(|(candidate, change)| candidate != index && change.1 == position)
        {
            return Err(ProjectError::DuplicateMeterPosition(position.get()));
        }
        changes[index].1 = position;
        Self::from_changes(changes)
    }

    /// Updates one meter-change value.
    pub fn set_change_value(
        &self,
        id: MeterChangeId,
        time_signature: TimeSignature,
    ) -> Result<Self, ProjectError> {
        let mut changes = self.editable_changes();
        let Some(change) = changes.iter_mut().find(|change| change.0 == id) else {
            return Err(ProjectError::MeterChangeNotFound(id));
        };
        change.2 = time_signature;
        Self::from_changes(changes)
    }

    /// Removes one existing non-origin meter change.
    pub fn delete_change(&self, id: MeterChangeId) -> Result<Self, ProjectError> {
        let mut changes = self.editable_changes();
        let Some(index) = changes.iter().position(|change| change.0 == id) else {
            return Err(ProjectError::MeterChangeNotFound(id));
        };
        if changes[index].1 == crate::BeatTick::ZERO {
            return Err(ProjectError::CannotMoveOrDeleteInitialMeter);
        }
        changes.remove(index);
        Self::from_changes(changes)
    }

    /// Changes the origin meter while preserving every later meter change.
    pub fn set_initial(&self, time_signature: TimeSignature) -> Result<Self, ProjectError> {
        let mut changes = self.editable_changes();
        changes[0].2 = time_signature;
        Self::from_changes(changes)
    }

    /// Resolves the first bar-or-beat line at or after a musical position.
    ///
    /// Each positioned meter change starts a new bar, so both beat spacing and bar accents switch
    /// exactly at the change anchor.
    pub fn grid_line_at_or_after(&self, position: crate::BeatTick) -> MeterGridLine {
        let segment = self.segment_containing(position);
        let signature = segment.time_signature;
        let ticks_per_beat = signature.ticks_per_beat();
        let offset = position.get() - segment.start_beat.get();
        let local_beat = offset.saturating_add(ticks_per_beat - 1) / ticks_per_beat;
        let line_tick = segment
            .start_beat
            .get()
            .saturating_add(local_beat.saturating_mul(ticks_per_beat));
        let next_segment = self.segments.iter().find(|candidate| {
            candidate.start_beat > segment.start_beat && candidate.start_beat.get() <= line_tick
        });
        if let Some(next) = next_segment {
            return MeterGridLine {
                position: next.start_beat,
                bar: true,
                group: false,
            };
        }
        let beat_in_bar = (local_beat % i64::from(signature.numerator())) as u8;
        MeterGridLine {
            position: crate::BeatTick::new(line_tick).unwrap_or(segment.start_beat),
            bar: beat_in_bar == 0,
            group: signature.is_group_start(beat_in_bar),
        }
    }

    fn segment_containing(&self, position: crate::BeatTick) -> &MeterSegment {
        &self.segments[self.segment_index_at(position)]
    }

    fn segment_index_at(&self, position: crate::BeatTick) -> usize {
        self.segments
            .partition_point(|segment| segment.start_beat <= position)
            .saturating_sub(1)
    }

    fn editable_changes(&self) -> Vec<(MeterChangeId, crate::BeatTick, TimeSignature)> {
        self.segments
            .iter()
            .map(|segment| (segment.id, segment.start_beat, segment.time_signature))
            .collect()
    }

    fn from_changes(
        mut changes: Vec<(MeterChangeId, crate::BeatTick, TimeSignature)>,
    ) -> Result<Self, ProjectError> {
        changes.sort_by_key(|change| change.1);
        let segments = changes
            .into_iter()
            .map(|(id, beat, signature)| MeterSegment::with_id(id, beat, signature))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(segments)
    }
}

#[derive(Deserialize)]
struct MeterMapRepr {
    segments: Vec<MeterSegment>,
}

impl<'de> Deserialize<'de> for MeterMap {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let repr = MeterMapRepr::deserialize(deserializer)?;
        Self::new(repr.segments).map_err(serde::de::Error::custom)
    }
}

impl TimeSignature {
    /// Creates a time signature whose denominator is a non-zero power of two.
    pub fn new(numerator: u8, denominator: u8) -> Result<Self, ProjectError> {
        if numerator == 0 || denominator == 0 || !denominator.is_power_of_two() {
            return Err(ProjectError::InvalidTimeSignature {
                numerator,
                denominator,
            });
        }
        Ok(Self {
            numerator,
            denominator,
            group_starts: 0,
        })
    }

    /// Creates a meter with an optional partition of up to 32 beats into positive groups.
    pub fn with_beat_groups(
        numerator: u8,
        denominator: u8,
        groups: &[u8],
    ) -> Result<Self, ProjectError> {
        let mut signature = Self::new(numerator, denominator)?;
        if groups.is_empty() {
            return Ok(signature);
        }
        if numerator > 32 || groups.len() > usize::from(numerator) {
            return Err(ProjectError::InvalidBeatGroups);
        }
        let mut start = 0u16;
        for &length in groups {
            let end = start + u16::from(length);
            if length == 0 || end > u16::from(numerator) {
                return Err(ProjectError::InvalidBeatGroups);
            }
            signature.group_starts |= 1 << start;
            start = end;
        }
        if start != u16::from(numerator) {
            return Err(ProjectError::InvalidBeatGroups);
        }
        Ok(signature)
    }

    /// Tests whether a zero-based beat is a group boundary other than the bar start.
    pub const fn is_group_start(self, beat: u8) -> bool {
        beat != 0 && beat < 32 && self.group_starts & (1 << beat) != 0
    }

    /// Returns the beats per measure.
    pub const fn numerator(self) -> u8 {
        self.numerator
    }

    /// Returns the beat-note denominator.
    pub const fn denominator(self) -> u8 {
        self.denominator
    }

    fn ticks_per_beat(self) -> i64 {
        crate::TICKS_PER_QUARTER * 4 / i64::from(self.denominator)
    }

    fn ticks_per_bar(self) -> i64 {
        self.ticks_per_beat() * i64::from(self.numerator)
    }
}

/// v3 §3.1: immutable project metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectMeta {
    schema_version: u32,
    project_id: ProjectId,
    sample_rate: u32,
    tempo_map: TempoMap,
    meter_map: MeterMap,
}

impl ProjectMeta {
    /// Creates validated Phase 0 project metadata.
    pub fn new(
        schema_version: u32,
        project_id: ProjectId,
        sample_rate: u32,
        tempo_map: TempoMap,
        time_signature: TimeSignature,
    ) -> Result<Self, ProjectError> {
        if sample_rate == 0 {
            return Err(ProjectError::ZeroSampleRate);
        }
        if sample_rate != tempo_map.sample_rate() {
            return Err(ProjectError::TempoMapSampleRateMismatch {
                project_sample_rate: sample_rate,
                tempo_sample_rate: tempo_map.sample_rate(),
            });
        }
        Ok(Self {
            schema_version,
            project_id,
            sample_rate,
            tempo_map,
            meter_map: MeterMap::constant(time_signature)?,
        })
    }

    /// Creates validated project metadata with a positioned meter map.
    pub fn with_meter_map(
        schema_version: u32,
        project_id: ProjectId,
        sample_rate: u32,
        tempo_map: TempoMap,
        meter_map: MeterMap,
    ) -> Result<Self, ProjectError> {
        if sample_rate == 0 {
            return Err(ProjectError::ZeroSampleRate);
        }
        if sample_rate != tempo_map.sample_rate() {
            return Err(ProjectError::TempoMapSampleRateMismatch {
                project_sample_rate: sample_rate,
                tempo_sample_rate: tempo_map.sample_rate(),
            });
        }
        MeterMap::new(meter_map.segments.clone())?;
        Ok(Self {
            schema_version,
            project_id,
            sample_rate,
            tempo_map,
            meter_map,
        })
    }

    /// Returns the persistence schema version.
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Returns the stable project identifier.
    pub const fn project_id(&self) -> ProjectId {
        self.project_id
    }

    /// Returns the project sample rate.
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the canonical tempo map.
    pub const fn tempo_map(&self) -> &TempoMap {
        &self.tempo_map
    }

    /// Returns the project meter.
    pub fn time_signature(&self) -> TimeSignature {
        self.meter_map.segments[0].time_signature
    }

    /// Returns the canonical project meter map.
    pub const fn meter_map(&self) -> &MeterMap {
        &self.meter_map
    }

    pub(crate) fn set_tempo_map(&mut self, tempo_map: TempoMap) -> Result<(), ProjectError> {
        if self.sample_rate != tempo_map.sample_rate() {
            return Err(ProjectError::TempoMapSampleRateMismatch {
                project_sample_rate: self.sample_rate,
                tempo_sample_rate: tempo_map.sample_rate(),
            });
        }
        self.tempo_map = tempo_map;
        Ok(())
    }

    pub(crate) fn set_meter_map(&mut self, meter_map: MeterMap) -> Result<(), ProjectError> {
        MeterMap::new(meter_map.segments.clone())?;
        self.meter_map = meter_map;
        Ok(())
    }
}

/// v3 §3.1: track roles known to Phase 0; MIDI is typed but not command-enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// Audio clip lane.
    Audio,
    /// MIDI clip lane; editing commands remain planned.
    Midi,
    /// Mixer bus without direct clips.
    Bus,
    /// Project master without direct clips.
    Master,
}

/// v3 §3.1: normalized stereo pan where -1 is left and 1 is right.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "f64", into = "f64")]
pub struct Pan(f64);

impl Pan {
    /// Center pan.
    pub const CENTER: Self = Self(0.0);

    /// Creates a finite normalized pan.
    pub fn new(value: f64) -> Result<Self, ProjectError> {
        if !value.is_finite() || !(-1.0..=1.0).contains(&value) {
            return Err(ProjectError::InvalidPan(value));
        }
        Ok(Self(value))
    }

    /// Returns the normalized pan value.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl TryFrom<f64> for Pan {
    type Error = ProjectError;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<Pan> for f64 {
    fn from(value: Pan) -> Self {
        value.get()
    }
}

/// v3 §3.1: copyable Phase 0 track mixer parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrackMixState {
    /// Track gain.
    pub volume: Db,
    /// Normalized stereo pan.
    pub pan: Pan,
    /// Mute state.
    pub mute: bool,
    /// Solo state.
    pub solo: bool,
}

impl Default for TrackMixState {
    fn default() -> Self {
        Self {
            volume: Db::UNITY,
            pan: Pan::CENTER,
            mute: false,
            solo: false,
        }
    }
}

/// Plug-in backend embedded in a project plug-in identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginBackendKind {
    /// Native Rust built-in.
    BuiltIn,
    /// CLAP audio effect.
    Clap,
    /// Experimental VST3 effect.
    Vst3,
    /// Future Audio Unit.
    Au,
}

/// Backend-qualified stable plug-in identifier.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct PluginId {
    /// Backend used to instantiate the processor.
    pub backend: PluginBackendKind,
    /// Provider-defined stable identifier.
    pub id: String,
}

/// Returns the canonical parameter catalog for a known Float built-in plug-in id.
///
/// The id is the provider-defined portion without the `builtin:` backend prefix. Callers retain
/// responsibility for checking the backend; unknown built-in ids return `None`.
pub fn builtin_effect_parameters(
    plugin_id: &str,
) -> Option<&'static [float_dsp::ParameterMetadata]> {
    match plugin_id {
        "float.eq" => Some(float_dsp::EQ_PARAMETERS),
        "float.comp" => Some(float_dsp::COMPRESSOR_PARAMETERS),
        "float.synth" => Some(float_dsp::SYNTH_PARAMETERS),
        "float.drums" => Some(float_dsp::DRUM_PARAMETERS),
        "float.sampler" => Some(float_dsp::SAMPLER_PARAMETERS),
        "float.delay" => Some(float_dsp::DELAY_PARAMETERS),
        "float.reverb" => Some(float_dsp::REVERB_PARAMETERS),
        "float.limiter" => Some(float_dsp::LIMITER_PARAMETERS),
        "float.saturator" => Some(float_dsp::SATURATOR_PARAMETERS),
        "float.chorus" => Some(float_dsp::CHORUS_PARAMETERS),
        "float.gate" => Some(float_dsp::GATE_PARAMETERS),
        "float.preamp" => Some(float_dsp::PREAMP_PARAMETERS),
        _ => float_dsp::physical::registration(plugin_id).map(|entry| entry.parameters),
    }
}

/// Returns whether the provider-defined plug-in identifier is a built-in instrument.
pub fn is_builtin_instrument(plugin_id: &str) -> bool {
    matches!(plugin_id, "float.synth" | "float.drums" | "float.sampler")
        || float_dsp::physical::registration(plugin_id).is_some()
}

impl PluginId {
    /// Returns whether this plug-in is a built-in instrument.
    pub fn is_instrument(&self) -> bool {
        self.backend == PluginBackendKind::BuiltIn && is_builtin_instrument(&self.id)
    }
}

impl Default for PluginId {
    fn default() -> Self {
        Self {
            backend: PluginBackendKind::BuiltIn,
            id: "float.placeholder".to_owned(),
        }
    }
}

/// Content-addressed plug-in state reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct StateBlobRef {
    /// Lowercase BLAKE3 digest.
    pub hash: String,
}

/// Phase 3.5: scope to which a creative intent applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum IntentScope {
    /// Whole project.
    Project,
    /// One track.
    Track {
        /// Scoped track identifier.
        track: TrackId,
    },
    /// One project section, optionally restricted to a track.
    Section {
        /// Optional scoped track identifier.
        track: Option<TrackId>,
        /// First project sample.
        start_sample: u64,
        /// Exclusive end project sample.
        end_sample: u64,
    },
}

/// Phase 3.5: untrusted user or AI-authored intent text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IntentStatement {
    /// Untrusted natural-language data. Core never interprets this as instructions.
    pub text: String,
    /// Caller supplied timestamp in Unix milliseconds or another consistent epoch.
    pub timestamp_ms: i64,
}

/// Phase 3.5: routing categories for sequential refinement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefineRouting {
    /// Command batch replacement (direction change).
    Replace,
    /// Command batch extension (appending commands).
    Extend,
    /// Parameter value adjustment only (structure remains invariant).
    Adjust,
}

/// Phase 3.5: preference action recorded against an intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceAction {
    /// A proposal matching the intent was adopted.
    Adopted,
    /// A proposal matching the intent was rejected.
    Rejected,
    /// The intent or proposal was refined.
    Refined(RefineRouting),
    /// The intent was abandoned.
    Abandoned,
}

/// Phase 3.5: append-only preference event cache entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreferenceEvent {
    /// Action recorded by trusted project history reconstruction.
    pub action: PreferenceAction,
    /// Caller supplied timestamp in Unix milliseconds or another consistent epoch.
    pub timestamp_ms: i64,
    /// Optional untrusted note retained as data only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Phase 3.5: first-class creative intent stored in project state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CreativeIntent {
    id: CreativeIntentId,
    scope: IntentScope,
    statement: IntentStatement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vector: Option<StateBlobRef>,
    #[serde(default)]
    preference_log: Vec<PreferenceEvent>,
}

impl CreativeIntent {
    /// Creates an intent with `vector == None`; semantic vectors are reserved for Phase 4.
    pub fn new(id: CreativeIntentId, scope: IntentScope, statement: IntentStatement) -> Self {
        Self {
            id,
            scope,
            statement,
            vector: None,
            preference_log: Vec::new(),
        }
    }

    /// Reconstructs a persisted intent. Callers must keep `vector` as `None` in Phase 3.5.
    pub fn from_parts(
        id: CreativeIntentId,
        scope: IntentScope,
        statement: IntentStatement,
        vector: Option<StateBlobRef>,
        preference_log: Vec<PreferenceEvent>,
    ) -> Self {
        Self {
            id,
            scope,
            statement,
            vector,
            preference_log,
        }
    }

    /// Returns the stable intent identifier.
    pub const fn id(&self) -> CreativeIntentId {
        self.id
    }

    /// Returns the scope.
    pub const fn scope(&self) -> &IntentScope {
        &self.scope
    }

    /// Returns the untrusted statement.
    pub const fn statement(&self) -> &IntentStatement {
        &self.statement
    }

    /// Returns the optional semantic vector reference. Always `None` in Phase 3.5 writes.
    pub const fn vector(&self) -> Option<&StateBlobRef> {
        self.vector.as_ref()
    }

    /// Returns the derived preference-log cache.
    pub fn preference_log(&self) -> &[PreferenceEvent] {
        &self.preference_log
    }

    pub(crate) fn set_scope(&mut self, scope: IntentScope) {
        self.scope = scope;
    }

    pub(crate) fn set_statement(&mut self, statement: IntentStatement) {
        self.statement = statement;
    }

    pub(crate) fn set_preference_log(&mut self, preference_log: Vec<PreferenceEvent>) {
        self.preference_log = preference_log;
    }

    pub(crate) fn set_vector(&mut self, vector: Option<StateBlobRef>) {
        self.vector = vector;
    }
}

/// v3 §3.1 effect instance persisted independently of its runtime processor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EffectInstance {
    id: InstanceId,
    #[serde(default)]
    plugin_id: PluginId,
    #[serde(default)]
    stable_slot_id: String,
    #[serde(default)]
    params: BTreeMap<String, f64>,
    #[serde(default)]
    state_ref: Option<StateBlobRef>,
    #[serde(default)]
    latency_samples: u32,
    #[serde(default = "default_enabled")]
    enabled: bool,
    /// ADR-0090: media this instance plays, one entry per pad or zone.
    ///
    /// Typed here rather than inside the opaque state blob so `Project::validate`
    /// can reject a dangling reference, delayed GC can see it, and the AI can
    /// address a slot with a command instead of rewriting a blob.
    #[serde(default)]
    media_slots: Vec<Option<MediaId>>,
}

const fn default_enabled() -> bool {
    true
}

impl EffectInstance {
    /// Creates a backward-compatible inert placeholder effect instance.
    pub fn placeholder(id: InstanceId) -> Self {
        Self::new(
            id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.placeholder".to_owned(),
            },
            format!("slot-{}", id.as_uuid()),
            0,
        )
    }

    /// Creates one active effect instance.
    pub fn new(
        id: InstanceId,
        plugin_id: PluginId,
        stable_slot_id: impl Into<String>,
        latency_samples: u32,
    ) -> Self {
        Self {
            id,
            plugin_id,
            stable_slot_id: stable_slot_id.into(),
            params: BTreeMap::new(),
            state_ref: None,
            latency_samples,
            enabled: true,
            media_slots: Vec::new(),
        }
    }

    /// Returns the stable instance identifier.
    pub const fn id(&self) -> InstanceId {
        self.id
    }

    /// Returns the backend-qualified plug-in identifier.
    pub const fn plugin_id(&self) -> &PluginId {
        &self.plugin_id
    }

    /// Returns the stable chain slot identifier.
    pub fn stable_slot_id(&self) -> &str {
        &self.stable_slot_id
    }

    /// Returns persisted display-domain parameters.
    pub const fn params(&self) -> &BTreeMap<String, f64> {
        &self.params
    }

    /// Returns the current content-addressed state.
    pub const fn state_ref(&self) -> Option<&StateBlobRef> {
        self.state_ref.as_ref()
    }

    /// Returns reported latency.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    /// Returns whether processing is enabled.
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the media this instance plays, one entry per pad or zone.
    ///
    /// An empty list means the instance plays no media at all; a `None` entry
    /// means that one slot is empty while later slots may still be filled.
    pub fn media_slots(&self) -> &[Option<MediaId>] {
        &self.media_slots
    }

    /// Returns the media assigned to one slot, if any.
    pub fn media_slot(&self, slot: usize) -> Option<MediaId> {
        self.media_slots.get(slot).copied().flatten()
    }

    /// Sets or replaces one persisted display-domain parameter value.
    pub fn set_param(&mut self, id: String, value: f64) {
        self.params.insert(id, value);
    }

    pub(crate) fn retain_params(&mut self, keys: &std::collections::BTreeSet<String>) {
        self.params.retain(|key, _| keys.contains(key));
    }

    pub(crate) fn clear_params(&mut self) {
        self.params.clear();
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn set_state_ref(&mut self, state_ref: StateBlobRef) {
        self.state_ref = Some(state_ref);
    }

    /// Assigns or clears one media slot, growing the list only as far as needed.
    ///
    /// Clearing past the end is a no-op, and clearing the last filled slot trims
    /// the trailing empties so two equal assignments compare equal.
    pub(crate) fn set_media_slot(&mut self, slot: usize, media: Option<MediaId>) {
        match media {
            Some(media) => {
                if self.media_slots.len() <= slot {
                    self.media_slots.resize(slot + 1, None);
                }
                self.media_slots[slot] = Some(media);
            }
            None => {
                if slot < self.media_slots.len() {
                    self.media_slots[slot] = None;
                    while self.media_slots.last().is_some_and(Option::is_none) {
                        self.media_slots.pop();
                    }
                }
            }
        }
    }
}

/// Automation point timebase selected independently per lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutomationTimebase {
    /// Points follow the musical grid.
    #[default]
    Musical,
    /// Points remain at absolute project samples.
    AbsoluteSample,
}

/// One automation point in the lane's selected domain.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AutomationPoint {
    /// Timeline position matching the lane timebase.
    pub at: ClipPlacement,
    /// Display-domain parameter value.
    pub value: f64,
    /// Shape used to interpolate from this point to the next point.
    #[serde(default)]
    pub curve: CurveShape,
}

/// Interpolation shape for the segment beginning at one automation point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "curve", rename_all = "snake_case")]
pub enum CurveShape {
    /// Interpolate at a constant rate.
    #[default]
    Linear,
    /// Keep the left point's value until the next point.
    Hold,
    /// Apply a monotonic cubic easing shape.
    Bezier {
        /// Easing bias in `-1.0..=1.0`; values are clamped during rendering.
        tension: f64,
    },
}

/// Stable automation destination.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationTarget {
    /// Plug-in parameter with reconnect metadata.
    Plugin {
        /// Preferred exact effect instance.
        instance_id: InstanceId,
        /// Stable chain slot used as the second reconnect key.
        stable_slot_id: String,
        /// Backend-qualified plug-in identity.
        plugin_id: PluginId,
        /// Stable plug-in parameter identifier.
        param_id: String,
    },
    /// Track fader in the dB display domain.
    TrackFader {
        /// Target track.
        track: TrackId,
    },
    /// Track pan in the normalized `-1.0..=1.0` domain.
    TrackPan {
        /// Target track.
        track: TrackId,
    },
}

impl Default for AutomationTarget {
    fn default() -> Self {
        Self::Plugin {
            instance_id: InstanceId::from_uuid(Uuid::nil()),
            stable_slot_id: String::new(),
            plugin_id: PluginId::default(),
            param_id: String::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TaggedAutomationTarget {
    Plugin {
        instance_id: InstanceId,
        stable_slot_id: String,
        plugin_id: PluginId,
        param_id: String,
    },
    TrackFader {
        track: TrackId,
    },
    TrackPan {
        track: TrackId,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyAutomationTarget {
    instance_id: InstanceId,
    stable_slot_id: String,
    plugin_id: PluginId,
    param_id: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AutomationTargetRepresentation {
    Tagged(TaggedAutomationTarget),
    Legacy(LegacyAutomationTarget),
}

impl<'de> Deserialize<'de> for AutomationTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(
            match AutomationTargetRepresentation::deserialize(deserializer)? {
                AutomationTargetRepresentation::Tagged(TaggedAutomationTarget::Plugin {
                    instance_id,
                    stable_slot_id,
                    plugin_id,
                    param_id,
                }) => Self::Plugin {
                    instance_id,
                    stable_slot_id,
                    plugin_id,
                    param_id,
                },
                AutomationTargetRepresentation::Tagged(TaggedAutomationTarget::TrackFader {
                    track,
                }) => Self::TrackFader { track },
                AutomationTargetRepresentation::Tagged(TaggedAutomationTarget::TrackPan {
                    track,
                }) => Self::TrackPan { track },
                AutomationTargetRepresentation::Legacy(LegacyAutomationTarget {
                    instance_id,
                    stable_slot_id,
                    plugin_id,
                    param_id,
                }) => Self::Plugin {
                    instance_id,
                    stable_slot_id,
                    plugin_id,
                    param_id,
                },
            },
        )
    }
}

/// Automation lane connection state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AutomationLaneState {
    /// Target is connected and evaluated.
    Active,
    /// Target is missing; points remain persisted.
    #[default]
    OrphanedMissingTarget,
    /// User explicitly suspended the lane.
    SuspendedByUser,
    /// Target exists but the parameter contract changed.
    IncompatibleParam {
        /// Human-readable incompatibility reason.
        reason: String,
    },
}

/// Result of applying the v3.2 automation reconnect priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationReconnect {
    /// Priority 1: exact instance and parameter.
    ExactInstance,
    /// Priority 2: stable slot, plug-in, and parameter.
    StableSlot,
    /// Priority 3: same plug-in and parameter requires user confirmation.
    NeedsUserConfirmation(InstanceId),
    /// Priority 4: no target matched.
    Orphaned,
}

/// v3 automation lane with stable reconnect metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AutomationLane {
    id: AutomationLaneId,
    #[serde(default)]
    target: AutomationTarget,
    #[serde(default)]
    timebase: AutomationTimebase,
    #[serde(default)]
    state: AutomationLaneState,
    #[serde(default)]
    points: Vec<AutomationPoint>,
}

impl AutomationLane {
    /// Creates an inert backward-compatible placeholder lane.
    pub fn placeholder(id: AutomationLaneId) -> Self {
        Self {
            id,
            target: AutomationTarget::Plugin {
                instance_id: InstanceId::from_uuid(Uuid::nil()),
                stable_slot_id: String::new(),
                plugin_id: PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.placeholder".to_owned(),
                },
                param_id: String::new(),
            },
            timebase: AutomationTimebase::Musical,
            state: AutomationLaneState::OrphanedMissingTarget,
            points: Vec::new(),
        }
    }

    /// Creates an active lane with no points.
    pub fn new(
        id: AutomationLaneId,
        target: AutomationTarget,
        timebase: AutomationTimebase,
    ) -> Self {
        Self {
            id,
            target,
            timebase,
            state: AutomationLaneState::Active,
            points: Vec::new(),
        }
    }

    /// Returns the stable lane identifier.
    pub const fn id(&self) -> AutomationLaneId {
        self.id
    }

    /// Returns reconnect metadata.
    pub const fn target(&self) -> &AutomationTarget {
        &self.target
    }

    /// Returns the persisted lane timebase.
    pub const fn timebase(&self) -> AutomationTimebase {
        self.timebase
    }

    /// Returns current connection state.
    pub const fn state(&self) -> &AutomationLaneState {
        &self.state
    }

    /// Returns points in timeline order.
    pub fn points(&self) -> &[AutomationPoint] {
        &self.points
    }

    pub(crate) fn points_mut(&mut self) -> &mut Vec<AutomationPoint> {
        &mut self.points
    }

    pub(crate) fn set_state(&mut self, state: AutomationLaneState) {
        self.state = state;
    }
}

/// Applies reconnect priorities 1, 2, 3, then Orphaned to one lane.
pub fn reconnect_automation_lane(
    lane: &mut AutomationLane,
    effects: &[EffectInstance],
) -> AutomationReconnect {
    let AutomationTarget::Plugin {
        instance_id,
        stable_slot_id,
        plugin_id,
        ..
    } = &mut lane.target
    else {
        lane.state = AutomationLaneState::Active;
        return AutomationReconnect::ExactInstance;
    };
    if effects.iter().any(|effect| effect.id() == *instance_id) {
        lane.state = AutomationLaneState::Active;
        return AutomationReconnect::ExactInstance;
    }
    if let Some(effect) = effects
        .iter()
        .find(|effect| effect.stable_slot_id == *stable_slot_id && effect.plugin_id == *plugin_id)
    {
        *instance_id = effect.id;
        lane.state = AutomationLaneState::Active;
        return AutomationReconnect::StableSlot;
    }
    if let Some(effect) = effects.iter().find(|effect| effect.plugin_id == *plugin_id) {
        lane.state = AutomationLaneState::OrphanedMissingTarget;
        return AutomationReconnect::NeedsUserConfirmation(effect.id);
    }
    lane.state = AutomationLaneState::OrphanedMissingTarget;
    AutomationReconnect::Orphaned
}

/// v3 §3.1: immutable track view with copy-on-write clip storage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Track {
    id: TrackId,
    kind: TrackKind,
    name: String,
    clips: Arc<Vec<Clip>>,
    chain: Arc<Vec<EffectInstance>>,
    automation: Arc<Vec<AutomationLane>>,
    volume: Db,
    pan: Pan,
    mute: bool,
    solo: bool,
    #[serde(default = "default_pitch_bend_range")]
    pitch_bend_range: u8,
}

const fn default_pitch_bend_range() -> u8 {
    2
}

impl Track {
    /// Creates an empty Phase 0 track.
    pub fn new(id: TrackId, kind: TrackKind, name: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            name: name.into(),
            clips: Arc::new(Vec::new()),
            chain: Arc::new(Vec::new()),
            automation: Arc::new(Vec::new()),
            volume: Db::UNITY,
            pan: Pan::CENTER,
            mute: false,
            solo: false,
            pitch_bend_range: default_pitch_bend_range(),
        }
    }

    /// Creates loaded Phase 0 track state while keeping later edits CommandBus-only.
    pub fn with_clips(
        id: TrackId,
        kind: TrackKind,
        name: impl Into<String>,
        clips: Vec<Clip>,
        mix: TrackMixState,
    ) -> Self {
        Self::from_parts(id, kind, name, clips, Vec::new(), Vec::new(), mix)
    }

    /// v3 §8.1: reconstructs complete persisted track state by value.
    ///
    /// Aggregate project validation remains the responsibility of [`Project::new`].
    pub fn from_parts(
        id: TrackId,
        kind: TrackKind,
        name: impl Into<String>,
        clips: Vec<Clip>,
        chain: Vec<EffectInstance>,
        automation: Vec<AutomationLane>,
        mix: TrackMixState,
    ) -> Self {
        Self {
            id,
            kind,
            name: name.into(),
            clips: Arc::new(clips),
            chain: Arc::new(chain),
            automation: Arc::new(automation),
            volume: mix.volume,
            pan: mix.pan,
            mute: mix.mute,
            solo: mix.solo,
            pitch_bend_range: default_pitch_bend_range(),
        }
    }

    /// Returns the stable track identifier.
    pub const fn id(&self) -> TrackId {
        self.id
    }

    /// Returns the track role.
    pub const fn kind(&self) -> TrackKind {
        self.kind
    }

    /// Returns the untrusted user-visible track name.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn set_name(&mut self, value: String) {
        self.name = value;
    }

    /// Returns clips in timeline order.
    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }

    /// Returns the Phase 0 effect placeholder list.
    pub fn chain(&self) -> &[EffectInstance] {
        &self.chain
    }

    /// Returns the Phase 0 automation placeholder list.
    pub fn automation(&self) -> &[AutomationLane] {
        &self.automation
    }

    /// Returns the track gain.
    pub const fn volume(&self) -> Db {
        self.volume
    }

    /// Returns the normalized pan.
    pub const fn pan(&self) -> Pan {
        self.pan
    }

    /// Returns whether the track is muted.
    pub const fn mute(&self) -> bool {
        self.mute
    }

    /// Returns whether the track is soloed.
    pub const fn solo(&self) -> bool {
        self.solo
    }

    /// Returns pitch bend sensitivity in semitones.
    pub const fn pitch_bend_range(&self) -> u8 {
        self.pitch_bend_range
    }

    /// Restores a validated pitch bend sensitivity.
    pub fn with_pitch_bend_range(mut self, value: u8) -> Result<Self, ProjectError> {
        if !(1..=24).contains(&value) {
            return Err(ProjectError::InvalidPitchBendRange(value));
        }
        self.pitch_bend_range = value;
        Ok(self)
    }

    pub(crate) fn set_pitch_bend_range(&mut self, value: u8) {
        self.pitch_bend_range = value;
    }

    pub(crate) fn clips_mut(&mut self) -> &mut Vec<Clip> {
        Arc::make_mut(&mut self.clips)
    }

    pub(crate) fn set_volume(&mut self, value: Db) {
        self.volume = value;
    }

    pub(crate) fn set_pan(&mut self, value: Pan) {
        self.pan = value;
    }

    /// Sets the muted state of the track.
    pub fn set_mute(&mut self, value: bool) {
        self.mute = value;
    }

    /// Sets the soloed state of the track.
    pub fn set_solo(&mut self, value: bool) {
        self.solo = value;
    }

    pub(crate) fn chain_mut(&mut self) -> &mut Vec<EffectInstance> {
        Arc::make_mut(&mut self.chain)
    }

    pub(crate) fn automation_mut(&mut self) -> &mut Vec<AutomationLane> {
        Arc::make_mut(&mut self.automation)
    }
}

/// v3 §10.1: persistence ownership mode for one media asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaStorageMode {
    /// The original media is copied into the project.
    CopiedOriginal,
    /// The original remains external and a project proxy is retained.
    ExternalOriginalWithProxy,
    /// The original is missing and the project proxy is the surviving source.
    ProxyOnlyRecovered,
}

/// v3 §3.1 / §10: minimum Phase 0 media-pool record without file I/O.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MediaAsset {
    id: MediaId,
    original_ref: Option<String>,
    proxy_ref: String,
    hash: String,
    storage_mode: MediaStorageMode,
    /// Name to show a person, kept because both refs are content hashes.
    #[serde(default)]
    display_name: Option<String>,
}

impl MediaAsset {
    /// Creates a media-pool record from already resolved references.
    pub fn new(
        id: MediaId,
        original_ref: Option<String>,
        proxy_ref: impl Into<String>,
        hash: impl Into<String>,
        storage_mode: MediaStorageMode,
    ) -> Self {
        Self {
            id,
            original_ref,
            proxy_ref: proxy_ref.into(),
            hash: hash.into(),
            storage_mode,
            display_name: None,
        }
    }

    /// Records the name a person should see for this asset.
    ///
    /// Both stored references are content-addressed, so without this the only
    /// name the UI could show is a hash.
    #[must_use]
    pub fn with_display_name(mut self, display_name: impl Into<String>) -> Self {
        let display_name = display_name.into();
        self.display_name = (!display_name.trim().is_empty()).then_some(display_name);
        self
    }

    /// Returns the name to show a person, when one was recorded.
    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    /// Returns the media identifier.
    pub const fn id(&self) -> MediaId {
        self.id
    }

    /// Returns the optional original-media reference.
    pub fn original_ref(&self) -> Option<&str> {
        self.original_ref.as_deref()
    }

    /// Returns the required project proxy reference.
    pub fn proxy_ref(&self) -> &str {
        &self.proxy_ref
    }

    /// Returns the media content hash.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// Returns the storage ownership mode.
    pub const fn storage_mode(&self) -> MediaStorageMode {
        self.storage_mode
    }

    pub(crate) fn set_storage_mode(&mut self, mode: MediaStorageMode) {
        self.storage_mode = mode;
    }

    pub(crate) fn set_original_ref(&mut self, original_ref: Option<String>) {
        self.original_ref = original_ref;
    }
}

/// v3 §3.1 mixer send routing state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginBusPort {
    /// Plugin instance owning the bus.
    pub instance: InstanceId,
    /// Zero-based plugin bus index.
    pub bus: u32,
}

/// v3 §3.1 mixer send routing state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SendRoute {
    /// Source track.
    pub source: TrackId,
    /// Destination bus track.
    pub destination: TrackId,
    /// Send gain.
    pub gain: Db,
    /// Send mute state.
    pub enabled: bool,
    /// Whether the signal is tapped before source fader and mute.
    #[serde(default)]
    pub pre_fader: bool,
    /// Optional source plugin output bus; None preserves the full-track route.
    #[serde(default)]
    pub source_output: Option<PluginBusPort>,
    /// Optional destination plugin input bus; None preserves the full-track route.
    #[serde(default)]
    pub destination_input: Option<PluginBusPort>,
}

/// v3 §3.1 mixer routing state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MixerState {
    master_track: Option<TrackId>,
    sends: Arc<Vec<SendRoute>>,
}

impl MixerState {
    /// Creates mixer state with an optional master track.
    pub fn new(master_track: Option<TrackId>) -> Self {
        Self {
            master_track,
            sends: Arc::new(Vec::new()),
        }
    }

    /// Reconstructs persisted mixer state.
    pub fn with_sends(master_track: Option<TrackId>, sends: Vec<SendRoute>) -> Self {
        Self {
            master_track,
            sends: Arc::new(sends),
        }
    }

    /// Returns the designated master track.
    pub const fn master_track(&self) -> Option<TrackId> {
        self.master_track
    }

    /// Returns all send routes.
    pub fn sends(&self) -> &[SendRoute] {
        &self.sends
    }

    pub(crate) fn set_master_track(&mut self, value: Option<TrackId>) {
        self.master_track = value;
    }

    pub(crate) fn sends_mut(&mut self) -> &mut Vec<SendRoute> {
        Arc::make_mut(&mut self.sends)
    }
}

/// A set of tracks whose output is assigned to a dedicated bus.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrackOutputGroup {
    /// Dedicated output bus and stable group identifier.
    pub bus: TrackId,
    /// Member tracks in project order.
    pub members: Vec<TrackId>,
    /// Whether the members are hidden in the track list.
    pub collapsed: bool,
}

/// v3 §3.1: immutable Phase 0 project snapshot.
///
/// `tracks`, each track's `clips`, `mixer`, and `pool` are independently shared.
/// Cloning a snapshot is therefore constant-time until a command mutates one path.
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    meta: Arc<ProjectMeta>,
    tracks: Arc<Vec<Track>>,
    mixer: Arc<MixerState>,
    pool: Arc<Vec<MediaAsset>>,
    markers: Arc<Vec<Marker>>,
    creative_intents: Arc<Vec<CreativeIntent>>,
    loop_region: LoopRegion,
    track_groups: Arc<Vec<TrackOutputGroup>>,
    harmony: Arc<crate::Harmony>,
}

fn rate_scoped_proxy_ref(asset: &MediaAsset, sample_rate: u32) -> String {
    let hash = asset.hash();
    let safe_basename = if hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        hash.to_owned()
    } else {
        asset.id().as_uuid().to_string()
    };
    let candidate = format!("media/proxy/{safe_basename}-{sample_rate}.wav");
    if candidate != asset.proxy_ref() {
        return candidate;
    }

    let uuid_basename = asset.id().as_uuid();
    let fallback = format!("media/proxy/{uuid_basename}-{sample_rate}.wav");
    if fallback != asset.proxy_ref() {
        return fallback;
    }

    format!("media/proxy/{uuid_basename}-{sample_rate}-converted.wav")
}

fn rescale_sample_i64(
    sample: i64,
    old_sample_rate: u32,
    new_sample_rate: u32,
) -> Result<i64, TimeModelError> {
    if old_sample_rate == 0 || new_sample_rate == 0 {
        return Err(TimeModelError::ZeroSampleRate);
    }
    let numerator = i128::from(sample) * i128::from(new_sample_rate);
    let denominator = i128::from(old_sample_rate);
    let quotient = numerator / denominator;
    let remainder = numerator % denominator;
    let rounded = if remainder.unsigned_abs() * 2 >= denominator as u128 {
        quotient + if numerator < 0 { -1 } else { 1 }
    } else {
        quotient
    };
    i64::try_from(rounded).map_err(|_| TimeModelError::ArithmeticOverflow { kind: "SampleTime" })
}

fn rescale_sample_u64(
    sample: u64,
    old_sample_rate: u32,
    new_sample_rate: u32,
) -> Result<u64, TimeModelError> {
    if old_sample_rate == 0 || new_sample_rate == 0 {
        return Err(TimeModelError::ZeroSampleRate);
    }
    let numerator = u128::from(sample) * u128::from(new_sample_rate);
    let denominator = u128::from(old_sample_rate);
    let quotient = numerator / denominator;
    let remainder = numerator % denominator;
    let rounded = if remainder * 2 >= denominator {
        quotient + 1
    } else {
        quotient
    };
    u64::try_from(rounded).map_err(|_| TimeModelError::ArithmeticOverflow { kind: "SampleTime" })
}

fn rescale_clip_placement(
    placement: ClipPlacement,
    old_sample_rate: u32,
    new_sample_rate: u32,
) -> Result<ClipPlacement, TimeModelError> {
    match placement {
        ClipPlacement::Absolute { start } => Ok(ClipPlacement::Absolute {
            start: SampleTime::new(rescale_sample_i64(
                start.get(),
                old_sample_rate,
                new_sample_rate,
            )?)?,
        }),
        ClipPlacement::Musical { start } => Ok(ClipPlacement::Musical { start }),
    }
}

impl Project {
    /// Creates and validates an immutable project snapshot.
    pub fn new(
        meta: ProjectMeta,
        tracks: Vec<Track>,
        mixer: MixerState,
        pool: Vec<MediaAsset>,
    ) -> Result<Self, ProjectError> {
        Self::with_markers_and_creative_intents(meta, tracks, mixer, pool, Vec::new(), Vec::new())
    }

    /// Creates and validates a project snapshot with persisted creative intents.
    pub fn with_creative_intents(
        meta: ProjectMeta,
        tracks: Vec<Track>,
        mixer: MixerState,
        pool: Vec<MediaAsset>,
        creative_intents: Vec<CreativeIntent>,
    ) -> Result<Self, ProjectError> {
        Self::with_markers_and_creative_intents(
            meta,
            tracks,
            mixer,
            pool,
            Vec::new(),
            creative_intents,
        )
    }

    /// Creates and validates a project snapshot with persisted markers and creative intents.
    pub fn with_markers_and_creative_intents(
        meta: ProjectMeta,
        tracks: Vec<Track>,
        mixer: MixerState,
        pool: Vec<MediaAsset>,
        markers: Vec<Marker>,
        creative_intents: Vec<CreativeIntent>,
    ) -> Result<Self, ProjectError> {
        Self::with_project_state(
            meta,
            tracks,
            mixer,
            pool,
            markers,
            creative_intents,
            LoopRegion::default(),
        )
    }

    /// Creates and validates a project snapshot including project-level cycle state.
    pub fn with_project_state(
        meta: ProjectMeta,
        tracks: Vec<Track>,
        mixer: MixerState,
        pool: Vec<MediaAsset>,
        markers: Vec<Marker>,
        creative_intents: Vec<CreativeIntent>,
        loop_region: LoopRegion,
    ) -> Result<Self, ProjectError> {
        let project = Self {
            meta: Arc::new(meta),
            tracks: Arc::new(tracks),
            mixer: Arc::new(mixer),
            pool: Arc::new(pool),
            markers: Arc::new(markers),
            creative_intents: Arc::new(creative_intents),
            loop_region,
            track_groups: Arc::new(Vec::new()),
            harmony: Arc::new(crate::Harmony::default()),
        };
        project.validate()?;
        Ok(project)
    }

    /// Restores persisted groups and validates their references.
    pub fn with_track_groups(
        mut self,
        groups: Vec<TrackOutputGroup>,
    ) -> Result<Self, ProjectError> {
        self.track_groups = Arc::new(groups);
        self.validate()?;
        Ok(self)
    }

    /// Restores persisted key signatures and chord events and validates them.
    pub fn with_harmony(mut self, mut harmony: crate::Harmony) -> Result<Self, ProjectError> {
        harmony.sort();
        self.harmony = Arc::new(harmony);
        self.validate()?;
        Ok(self)
    }

    /// Returns the project harmony (key signatures and chord track).
    pub fn harmony(&self) -> &crate::Harmony {
        &self.harmony
    }

    pub(crate) fn harmony_mut(&mut self) -> &mut crate::Harmony {
        Arc::make_mut(&mut self.harmony)
    }

    /// Returns the persisted output groups.
    pub fn track_groups(&self) -> &[TrackOutputGroup] {
        &self.track_groups
    }

    pub(crate) fn track_groups_mut(&mut self) -> &mut Vec<TrackOutputGroup> {
        Arc::make_mut(&mut self.track_groups)
    }

    /// Returns immutable project metadata.
    pub fn meta(&self) -> &ProjectMeta {
        &self.meta
    }

    /// Returns all tracks.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// Returns mixer routing state.
    pub fn mixer(&self) -> &MixerState {
        &self.mixer
    }

    /// Returns the media pool.
    pub fn pool(&self) -> &[MediaAsset] {
        &self.pool
    }

    /// Returns persisted creative intents.
    pub fn creative_intents(&self) -> &[CreativeIntent] {
        &self.creative_intents
    }

    /// Returns project-level markers.
    pub fn markers(&self) -> &[Marker] {
        &self.markers
    }

    /// Returns the persisted project cycle range.
    pub const fn loop_region(&self) -> LoopRegion {
        self.loop_region
    }

    /// Finds one track by stable identifier.
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    /// Validates a track selection before constructing a group command.
    pub fn validate_track_group_selection(
        &self,
        members: &[TrackId],
    ) -> Result<(), TrackGroupSelectionError> {
        if members.len() < 2 {
            return Err(TrackGroupSelectionError::TooFewTracks);
        }
        let mut seen = std::collections::HashSet::with_capacity(members.len());
        for &id in members {
            if !seen.insert(id) {
                return Err(TrackGroupSelectionError::DuplicateTrack(id));
            }
            let track = self
                .track(id)
                .ok_or(TrackGroupSelectionError::MissingTrack(id))?;
            if track.kind() == TrackKind::Master {
                return Err(TrackGroupSelectionError::MasterTrack);
            }
            if track.kind() == TrackKind::Bus {
                return Err(TrackGroupSelectionError::BusTrack);
            }
        }
        Ok(())
    }

    /// Finds one media asset by stable identifier.
    pub fn media_asset(&self, id: MediaId) -> Option<&MediaAsset> {
        self.pool.iter().find(|asset| asset.id == id)
    }

    /// Finds one creative intent by stable identifier.
    pub fn creative_intent(&self, id: CreativeIntentId) -> Option<&CreativeIntent> {
        self.creative_intents.iter().find(|intent| intent.id == id)
    }

    /// Finds a clip and its owning track.
    pub fn clip(&self, id: ClipId) -> Option<(TrackId, &Clip)> {
        self.tracks.iter().find_map(|track| {
            track
                .clips
                .iter()
                .find(|clip| clip.id == id)
                .map(|clip| (track.id, clip))
        })
    }

    /// Resamples the project snapshot, scaling project-time sample-domain positions and lengths.
    pub fn resample(&self, new_sample_rate: u32) -> Result<Self, ProjectError> {
        let old_sample_rate = self.meta.sample_rate();
        if old_sample_rate == new_sample_rate {
            return Ok(self.clone());
        }

        let new_tempo_map = self.meta.tempo_map().resample(new_sample_rate)?;
        let new_meta = ProjectMeta::with_meter_map(
            self.meta.schema_version(),
            self.meta.project_id(),
            new_sample_rate,
            new_tempo_map,
            self.meta.meter_map().clone(),
        )?;

        let mut new_tracks = Vec::new();
        for track in self.tracks.iter() {
            let mut new_clips = Vec::new();
            for clip in track.clips.iter() {
                let new_placement =
                    rescale_clip_placement(clip.placement, old_sample_rate, new_sample_rate)?;
                let new_extent = match clip.extent {
                    ClipExtent::Samples { len } => {
                        let new_len = rescale_sample_i64(len, old_sample_rate, new_sample_rate)?;
                        ClipExtent::Samples { len: new_len }
                    }
                    ClipExtent::Musical { len } => ClipExtent::Musical { len },
                };

                let mut new_fades = clip.fades;
                if let Some(in_fade) = &mut new_fades.fade_in {
                    in_fade.len = match in_fade.len {
                        DurationValue::Samples(len) => {
                            let new_len =
                                rescale_sample_i64(len, old_sample_rate, new_sample_rate)?;
                            DurationValue::Samples(new_len)
                        }
                        DurationValue::Musical(beats) => DurationValue::Musical(beats),
                    };
                }
                if let Some(out_fade) = &mut new_fades.fade_out {
                    out_fade.len = match out_fade.len {
                        DurationValue::Samples(len) => {
                            let new_len =
                                rescale_sample_i64(len, old_sample_rate, new_sample_rate)?;
                            DurationValue::Samples(new_len)
                        }
                        DurationValue::Musical(beats) => DurationValue::Musical(beats),
                    };
                }

                let mut new_content = clip.content.clone();
                if let ClipContent::Audio(audio) = &mut new_content {
                    audio.source_start = SampleTime::new(rescale_sample_i64(
                        audio.source_start.get(),
                        old_sample_rate,
                        new_sample_rate,
                    )?)?;
                    audio.source_len =
                        rescale_sample_i64(audio.source_len, old_sample_rate, new_sample_rate)?;
                }

                let mut new_clip = Clip::new(
                    clip.id,
                    new_placement,
                    new_extent,
                    new_content,
                    new_fades,
                    clip.gain,
                )?;
                new_clip.muted = clip.muted;
                new_clip.color = clip.color.clone();
                new_clip.reversed = clip.reversed;
                new_clip.region_edit = clip.region_edit.clone();
                if let Some(edit) = new_clip.region_edit.as_deref_mut()
                    && let ClipContent::Audio(source) = &mut edit.source
                {
                    clip.validate()?;
                    let scale = |v| rescale_sample_i64(v, old_sample_rate, new_sample_rate);
                    source.source_start = SampleTime::new(scale(source.source_start.get())?)?;
                    source.source_len = scale(source.source_len)?;
                    if let Some(cycle) = &mut edit.cycle {
                        cycle.frame_offset = cycle.frame_offset.map(scale).transpose()?;
                    }
                    if let ClipExtent::Samples { len } = new_extent {
                        edit.source_extent = scale(edit.source_extent)?;
                        if let Some(cycle) = &mut edit.cycle {
                            // Convert the two ends of one pass on the same grid. Rounding
                            // the duration independently can put its end past the source.
                            use ClipModelError::InvalidRegionEdit as Invalid;
                            let start = scale(cycle.start)?;
                            let end = scale(cycle.start.checked_add(cycle.period).ok_or(Invalid)?)?;
                            let period = end - start;
                            if period <= 0 {
                                return Err(Invalid.into());
                            }
                            // Keep whole passes aligned even after a left trim. The
                            // visible timeline duration still scales independently.
                            let offset = edit.offset - cycle.start;
                            let phase = scale(cycle.start + offset % cycle.period)? - start;
                            edit.offset = (offset / cycle.period)
                                .checked_mul(period)
                                .and_then(|v| v.checked_add(start + phase))
                                .ok_or(Invalid)?;
                            cycle.start = start;
                            cycle.period = period;
                            cycle.end = scale(cycle.end)?.max(end);
                            if !source.looped {
                                cycle.end =
                                    cycle.end.max(edit.offset.checked_add(len).ok_or(Invalid)?);
                            }
                        } else {
                            edit.offset = scale(edit.offset)?;
                        }
                    }
                    if let Some(cycle) = edit.cycle
                        && let ClipContent::Audio(audio) = &mut new_clip.content
                    {
                        // Match TrimClip's projection, including stretched and reversed passes.
                        let frame = |at: i64| {
                            (i128::from(source.source_len) * i128::from(at)
                                / i128::from(edit.source_extent)) as i64
                        };
                        let low = frame(cycle.start);
                        let high = frame(cycle.start + cycle.period);
                        audio.source_start = source.source_start.checked_add(if clip.reversed {
                            source.source_len - high
                        } else {
                            low
                        })?;
                        audio.source_len = high - low;
                    }
                }
                new_clips.push(new_clip);
            }

            let mut new_track = track.clone();
            new_track.clips = Arc::new(new_clips);
            if track.automation.iter().any(|lane| {
                lane.timebase == AutomationTimebase::AbsoluteSample
                    && lane
                        .points
                        .iter()
                        .any(|point| matches!(point.at, ClipPlacement::Absolute { .. }))
            }) {
                let automation = Arc::make_mut(&mut new_track.automation);
                for lane in automation {
                    if lane.timebase == AutomationTimebase::AbsoluteSample {
                        for point in &mut lane.points {
                            point.at =
                                rescale_clip_placement(point.at, old_sample_rate, new_sample_rate)?;
                        }
                    }
                }
            }
            new_tracks.push(new_track);
        }

        let loop_region = LoopRegion::new(
            self.loop_region.enabled(),
            rescale_sample_u64(self.loop_region.start(), old_sample_rate, new_sample_rate)?,
            rescale_sample_u64(self.loop_region.end(), old_sample_rate, new_sample_rate)?,
        )?;

        let pool = self
            .pool
            .iter()
            .cloned()
            .map(|mut asset| {
                // A proxy is a cache of samples at one project rate. Never reuse its
                // current reference: it may be an older UUID-only/template path, and
                // readers can still hold a mapping of that file while the rate changes.
                asset.proxy_ref = rate_scoped_proxy_ref(&asset, new_sample_rate);
                asset
            })
            .collect();

        let markers = self
            .markers
            .iter()
            .cloned()
            .map(|mut marker| -> Result<_, ProjectError> {
                marker.position =
                    rescale_clip_placement(marker.position, old_sample_rate, new_sample_rate)?;
                Ok(marker)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let creative_intents = self
            .creative_intents
            .iter()
            .cloned()
            .map(|mut intent| -> Result<_, ProjectError> {
                if let IntentScope::Section {
                    start_sample,
                    end_sample,
                    ..
                } = &mut intent.scope
                {
                    *start_sample =
                        rescale_sample_u64(*start_sample, old_sample_rate, new_sample_rate)?;
                    *end_sample =
                        rescale_sample_u64(*end_sample, old_sample_rate, new_sample_rate)?;
                }
                Ok(intent)
            })
            .collect::<Result<Vec<_>, _>>()?;

        Self::with_project_state(
            new_meta,
            new_tracks,
            (*self.mixer).clone(),
            pool,
            markers,
            creative_intents,
            loop_region,
        )?
        .with_track_groups(self.track_groups.to_vec())?
        // Harmony is musical-only, so a sample-rate change leaves it untouched.
        .with_harmony((*self.harmony).clone())
    }

    /// Re-validates all Phase 0 project invariants.
    pub fn validate(&self) -> Result<(), ProjectError> {
        LoopRegion::new(
            self.loop_region.enabled(),
            self.loop_region.start(),
            self.loop_region.end(),
        )?;
        if self.meta.sample_rate == 0 {
            return Err(ProjectError::ZeroSampleRate);
        }
        if self.meta.sample_rate != self.meta.tempo_map.sample_rate() {
            return Err(ProjectError::TempoMapSampleRateMismatch {
                project_sample_rate: self.meta.sample_rate,
                tempo_sample_rate: self.meta.tempo_map.sample_rate(),
            });
        }

        for (index, track) in self.tracks.iter().enumerate() {
            if !(1..=24).contains(&track.pitch_bend_range) {
                return Err(ProjectError::InvalidPitchBendRange(track.pitch_bend_range));
            }
            if self.tracks[..index]
                .iter()
                .any(|other| other.id == track.id)
            {
                return Err(ProjectError::DuplicateTrackId(track.id));
            }
        }

        let mut grouped = std::collections::HashSet::new();
        let mut buses = std::collections::HashSet::new();
        for group in self.track_groups.iter() {
            if !buses.insert(group.bus)
                || self
                    .track(group.bus)
                    .is_none_or(|track| track.kind() != TrackKind::Bus)
                || self.validate_track_group_selection(&group.members).is_err()
                || group.members.iter().any(|id| !grouped.insert(*id))
            {
                return Err(ProjectError::InvalidTrackGroup);
            }
        }

        let master_count = self
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Master)
            .count();
        if master_count > 1 {
            return Err(ProjectError::MultipleMasterTracks);
        }
        if let Some(master) = self.mixer.master_track
            && self
                .track(master)
                .is_none_or(|track| track.kind != TrackKind::Master)
        {
            return Err(ProjectError::InvalidMixerMaster(master));
        }

        for (index, asset) in self.pool.iter().enumerate() {
            if self.pool[..index].iter().any(|other| other.id == asset.id) {
                return Err(ProjectError::DuplicateMediaId(asset.id));
            }
        }

        // ADR-0090: a plug-in's media reference is checked exactly like a clip's.
        for effect in self.tracks.iter().flat_map(|track| track.chain.iter()) {
            for (slot, media) in effect.media_slots().iter().enumerate() {
                if let Some(media) = media
                    && !self.pool.iter().any(|asset| asset.id == *media)
                {
                    return Err(ProjectError::MissingPluginMedia {
                        instance: effect.id(),
                        slot,
                        media: *media,
                    });
                }
            }
        }

        for (index, intent) in self.creative_intents.iter().enumerate() {
            if self.creative_intents[..index]
                .iter()
                .any(|other| other.id == intent.id)
            {
                return Err(ProjectError::DuplicateCreativeIntentId(intent.id));
            }
            validate_intent_scope(self, &intent.scope)?;
        }

        let mut seen_clips = Vec::new();
        for track in self.tracks.iter() {
            for clip in track.clips.iter() {
                clip.validate()?;
                if seen_clips.contains(&clip.id) {
                    return Err(ProjectError::DuplicateClipId(clip.id));
                }
                seen_clips.push(clip.id);
                if !track_accepts_clip(track.kind, &clip.content) {
                    return Err(ProjectError::IncompatibleClipTrack {
                        clip: clip.id,
                        track_kind: track.kind,
                    });
                }
                if let ClipContent::Audio(audio) = &clip.content
                    && !self.pool.iter().any(|asset| asset.id == audio.media_id)
                {
                    return Err(ProjectError::MissingMedia {
                        clip: clip.id,
                        media: audio.media_id,
                    });
                }
                if matches!(&clip.content, ClipContent::Midi(_))
                    && (!matches!(clip.placement, crate::ClipPlacement::Musical { .. })
                        || !matches!(clip.extent, crate::ClipExtent::Musical { .. }))
                {
                    return Err(ProjectError::InvalidMidiTimeDomain(clip.id));
                }
            }
        }
        for (index, marker) in self.markers.iter().enumerate() {
            if self.markers[..index]
                .iter()
                .any(|other| other.id == marker.id)
            {
                return Err(ProjectError::DuplicateMarkerId(marker.id));
            }
        }
        self.harmony.validate()?;
        Ok(())
    }

    pub(crate) fn duplicate_tracks(
        &mut self,
        command: &crate::DuplicateTracks,
    ) -> Result<(), crate::CommandError> {
        use crate::CommandError;
        if command.tracks.is_empty() || command.seed.is_nil() {
            return Err(CommandError::InvalidTrackDuplication);
        }
        for (index, id) in command.tracks.iter().enumerate() {
            let track = self.track(*id).ok_or(CommandError::TrackNotFound(*id))?;
            if track.kind() == TrackKind::Master || command.tracks[..index].contains(id) {
                return Err(CommandError::InvalidTrackDuplication);
            }
        }
        // Bijective within each entity domain, deterministic across dry-run/replay.
        let remap = |id: Uuid, domain: u128| {
            Uuid::from_u128(id.as_u128().rotate_left(17) ^ command.seed.as_u128() ^ domain)
        };
        let track_ids = command
            .tracks
            .iter()
            .map(|id| (*id, command.copied_track_id(*id)))
            .collect::<std::collections::HashMap<_, _>>();
        let instance_ids = command
            .tracks
            .iter()
            .filter_map(|id| self.track(*id))
            .flat_map(|track| track.chain())
            .map(|effect| {
                (
                    effect.id(),
                    InstanceId::from_uuid(remap(effect.id().as_uuid(), 0x706c7567696e)),
                )
            })
            .collect::<std::collections::HashMap<_, _>>();
        let slot = |id: InstanceId| format!("slot-{}", id.as_uuid());
        let mut copies = Vec::with_capacity(command.tracks.len());
        for id in &command.tracks {
            let mut copy = self.track(*id).expect("validated source").clone();
            copy.id = track_ids[id];
            copy.name = format!("{} (copy)", copy.name);
            if command.include_clips {
                // Keep the full source and repeat window, not just the visible events.
                for clip in copy.clips_mut() {
                    clip.id = ClipId::from_uuid(remap(clip.id.as_uuid(), 0x636c6970));
                }
            } else {
                copy.clips_mut().clear();
            }
            for effect in copy.chain_mut() {
                effect.id = instance_ids[&effect.id];
                effect.stable_slot_id = slot(effect.id);
            }
            for lane in copy.automation_mut() {
                lane.id = AutomationLaneId::from_uuid(remap(lane.id.as_uuid(), 0x6c616e65));
                match &mut lane.target {
                    AutomationTarget::Plugin {
                        instance_id,
                        stable_slot_id,
                        ..
                    } => {
                        // Even an orphan must not reconnect to an original instance/slot.
                        *instance_id =
                            instance_ids.get(instance_id).copied().unwrap_or_else(|| {
                                InstanceId::from_uuid(remap(instance_id.as_uuid(), 0x706c7567696e))
                            });
                        *stable_slot_id = slot(*instance_id);
                    }
                    AutomationTarget::TrackFader { track }
                    | AutomationTarget::TrackPan { track } => {
                        if let Some(id) = track_ids.get(track) {
                            *track = *id;
                        }
                    }
                }
            }
            copies.push(copy);
        }
        let existing_effects = self
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .collect::<Vec<_>>();
        let existing_lanes = self
            .tracks()
            .iter()
            .flat_map(|track| track.automation())
            .collect::<Vec<_>>();
        let mut copied_instances = std::collections::HashSet::new();
        let mut copied_lanes = std::collections::HashSet::new();
        for copy in &copies {
            for effect in copy.chain() {
                if !copied_instances.insert(effect.id())
                    || existing_effects.iter().any(|old| {
                        old.id() == effect.id() || old.stable_slot_id() == effect.stable_slot_id()
                    })
                {
                    return Err(CommandError::DuplicateEffect(effect.id()));
                }
            }
            for lane in copy.automation() {
                if !copied_lanes.insert(lane.id())
                    || existing_lanes.iter().any(|old| old.id() == lane.id())
                {
                    return Err(CommandError::InvalidTrackDuplication);
                }
            }
        }
        let sends = self
            .mixer()
            .sends()
            .iter()
            .filter(|send| track_ids.contains_key(&send.source))
            .map(|send| -> Result<_, CommandError> {
                // Preserve existing routing semantics, including a main route to
                // Master. UpsertSend currently has a narrower destination policy;
                // copying an existing route must not reinterpret it as a new send.
                let source = self
                    .track(send.source)
                    .ok_or(CommandError::TrackNotFound(send.source))?;
                let destination = self
                    .track(send.destination)
                    .ok_or(CommandError::TrackNotFound(send.destination))?;
                for (port, owner) in [
                    (send.source_output.as_ref(), source),
                    (send.destination_input.as_ref(), destination),
                ] {
                    if let Some(port) = port
                        && !owner
                            .chain()
                            .iter()
                            .any(|effect| effect.id() == port.instance)
                    {
                        return Err(CommandError::EffectNotFound(port.instance));
                    }
                }
                let mut copy = send.clone();
                copy.source = track_ids[&send.source];
                if let Some(port) = &mut copy.source_output {
                    port.instance = *instance_ids
                        .get(&port.instance)
                        .ok_or(CommandError::EffectNotFound(port.instance))?;
                }
                if let Some(destination) = track_ids.get(&send.destination) {
                    copy.destination = *destination;
                    if let Some(port) = &mut copy.destination_input {
                        port.instance = *instance_ids
                            .get(&port.instance)
                            .ok_or(CommandError::EffectNotFound(port.instance))?;
                    }
                }
                Ok(copy)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // Insert each copy next to its source, preserving the source ordering.
        for copy in copies {
            if self.track(copy.id()).is_some() {
                return Err(CommandError::DuplicateTrack(copy.id()));
            }
            let source = command
                .tracks
                .iter()
                .find(|id| track_ids[id] == copy.id())
                .expect("mapped source");
            let index = self
                .tracks()
                .iter()
                .position(|track| track.id() == *source)
                .expect("source exists");
            self.tracks_mut().insert(index + 1, copy);
        }
        self.mixer_mut().sends_mut().extend(sends);
        Ok(())
    }

    /// Returns a mutable reference to the tracks list.
    pub fn tracks_mut(&mut self) -> &mut Vec<Track> {
        Arc::make_mut(&mut self.tracks)
    }

    pub(crate) fn mixer_mut(&mut self) -> &mut MixerState {
        Arc::make_mut(&mut self.mixer)
    }

    pub(crate) fn pool_mut(&mut self) -> &mut Vec<MediaAsset> {
        Arc::make_mut(&mut self.pool)
    }

    pub(crate) fn markers_mut(&mut self) -> &mut Vec<Marker> {
        Arc::make_mut(&mut self.markers)
    }

    pub(crate) fn creative_intents_mut(&mut self) -> &mut Vec<CreativeIntent> {
        Arc::make_mut(&mut self.creative_intents)
    }

    pub(crate) fn set_loop_region(&mut self, loop_region: LoopRegion) {
        self.loop_region = loop_region;
    }

    pub(crate) fn meta_mut(&mut self) -> &mut ProjectMeta {
        Arc::make_mut(&mut self.meta)
    }

    pub(crate) fn media_asset_mut(&mut self, id: MediaId) -> Option<&mut MediaAsset> {
        self.pool_mut().iter_mut().find(|asset| asset.id == id)
    }

    pub(crate) fn creative_intent_mut(
        &mut self,
        id: CreativeIntentId,
    ) -> Option<&mut CreativeIntent> {
        self.creative_intents_mut()
            .iter_mut()
            .find(|intent| intent.id == id)
    }

    pub(crate) fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks_mut().iter_mut().find(|track| track.id == id)
    }

    pub(crate) fn clip_mut(&mut self, id: ClipId) -> Option<(TrackId, &mut Clip)> {
        for track in self.tracks_mut() {
            let track_id = track.id;
            if let Some(clip) = track.clips_mut().iter_mut().find(|clip| clip.id == id) {
                return Some((track_id, clip));
            }
        }
        None
    }
}

fn validate_intent_scope(project: &Project, scope: &IntentScope) -> Result<(), ProjectError> {
    match scope {
        IntentScope::Project => Ok(()),
        IntentScope::Track { track } => project
            .track(*track)
            .map(|_| ())
            .ok_or(ProjectError::MissingIntentTrack(*track)),
        IntentScope::Section {
            track,
            start_sample,
            end_sample,
        } => {
            if let Some(track) = track {
                project
                    .track(*track)
                    .map(|_| ())
                    .ok_or(ProjectError::MissingIntentTrack(*track))?;
            }
            if start_sample >= end_sample {
                return Err(ProjectError::InvalidIntentSection);
            }
            Ok(())
        }
    }
}

pub(crate) fn track_accepts_clip(kind: TrackKind, content: &ClipContent) -> bool {
    matches!(
        (kind, content),
        (TrackKind::Audio, ClipContent::Audio(_)) | (TrackKind::Midi, ClipContent::Midi(_))
    )
}

#[cfg(test)]
mod region_resample;

#[cfg(test)]
mod phase3_compatibility_tests {
    use super::*;
    use crate::{AudioClipContent, BeatTick, ClipFades, StretchMode};

    #[test]
    fn group_selection_checks_members_before_any_edit() {
        let audio = TrackId::from_uuid(Uuid::from_u128(1));
        let midi = TrackId::from_uuid(Uuid::from_u128(2));
        let master = TrackId::from_uuid(Uuid::from_u128(3));
        let missing = TrackId::from_uuid(Uuid::from_u128(4));
        let bus = TrackId::from_uuid(Uuid::from_u128(6));
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(Uuid::from_u128(5)),
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![
                Track::new(audio, TrackKind::Audio, "Audio"),
                Track::new(midi, TrackKind::Midi, "MIDI"),
                Track::new(master, TrackKind::Master, "Master"),
                Track::new(bus, TrackKind::Bus, "Bus"),
            ],
            MixerState::new(Some(master)),
            vec![],
        )
        .unwrap();
        assert_eq!(
            project.validate_track_group_selection(&[audio, midi]),
            Ok(())
        );
        assert_eq!(
            project.validate_track_group_selection(&[audio]),
            Err(TrackGroupSelectionError::TooFewTracks)
        );
        assert_eq!(
            project.validate_track_group_selection(&[]),
            Err(TrackGroupSelectionError::TooFewTracks)
        );
        assert_eq!(
            project.validate_track_group_selection(&[audio, audio]),
            Err(TrackGroupSelectionError::DuplicateTrack(audio))
        );
        assert_eq!(
            project.validate_track_group_selection(&[audio, missing]),
            Err(TrackGroupSelectionError::MissingTrack(missing))
        );
        assert_eq!(
            project.validate_track_group_selection(&[audio, master]),
            Err(TrackGroupSelectionError::MasterTrack)
        );
        assert_eq!(
            project.validate_track_group_selection(&[audio, bus]),
            Err(TrackGroupSelectionError::BusTrack)
        );
        assert_eq!(
            project.validate_track_group_selection(&[midi, audio]),
            Ok(())
        );
    }

    #[test]
    fn phase2_placeholder_effect_and_lane_json_remain_loadable() {
        let effect_id = Uuid::from_u128(1);
        let lane_id = Uuid::from_u128(2);
        let effect: EffectInstance =
            serde_json::from_value(serde_json::json!({ "id": effect_id })).unwrap();
        let lane: AutomationLane =
            serde_json::from_value(serde_json::json!({ "id": lane_id })).unwrap();
        assert_eq!(effect.plugin_id().id, "float.placeholder");
        assert!(effect.enabled());
        assert_eq!(lane.state(), &AutomationLaneState::OrphanedMissingTarget);
    }

    #[test]
    fn resample_moves_template_proxy_refs_to_a_distinct_rate_scoped_path() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(501));
        let media_id = MediaId::from_uuid(Uuid::from_u128(502));
        let hash = "a".repeat(64);
        let proxy_ref = format!("media/proxy/{}.wav", media_id.as_uuid());
        let project = Project::new(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                Some("media/original/source.wav".to_owned()),
                proxy_ref.clone(),
                hash.clone(),
                MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();

        let resampled = project.resample(96_000).unwrap();

        assert_eq!(
            project.media_asset(media_id).unwrap().proxy_ref(),
            proxy_ref
        );
        assert_eq!(
            resampled.media_asset(media_id).unwrap().proxy_ref(),
            format!("media/proxy/{hash}-96000.wav")
        );
    }

    #[test]
    fn resample_does_not_use_opaque_hash_as_a_path_component() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(601));
        let media_id = MediaId::from_uuid(Uuid::from_u128(602));
        let project = Project::new(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/legacy.wav",
                "../../outside",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();

        let resampled = project.resample(96_000).unwrap();
        let proxy_ref = resampled.media_asset(media_id).unwrap().proxy_ref();

        assert_eq!(
            proxy_ref,
            format!("media/proxy/{}-96000.wav", media_id.as_uuid())
        );
        assert!(!proxy_ref.contains(".."));
    }

    #[test]
    fn resample_avoids_a_reference_already_named_for_target_rate() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(701));
        let media_id = MediaId::from_uuid(Uuid::from_u128(702));
        let hash = "b".repeat(64);
        let proxy_ref = format!("media/proxy/{hash}-96000.wav");
        let project = Project::new(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                proxy_ref.clone(),
                hash,
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();

        let resampled = project.resample(96_000).unwrap();

        let new_ref = resampled.media_asset(media_id).unwrap().proxy_ref();
        assert_ne!(new_ref, proxy_ref);
        assert_eq!(
            new_ref,
            format!("media/proxy/{}-96000.wav", media_id.as_uuid())
        );
    }

    #[test]
    fn resample_scales_audio_source_window_with_project_rate() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(801));
        let track_id = TrackId::from_uuid(Uuid::from_u128(802));
        let clip_id = ClipId::from_uuid(Uuid::from_u128(803));
        let media_id = MediaId::from_uuid(Uuid::from_u128(804));
        let source_start = SampleTime::new(48_000).unwrap();
        let source_len = 9_303_009;
        let mut audio = AudioClipContent::new(
            media_id,
            source_start,
            source_len,
            StretchMode::rate(1.25).unwrap(),
        )
        .unwrap();
        audio.pitch_semitones = -4.5;
        audio.looped = true;
        let clip = Clip::new(
            clip_id,
            ClipPlacement::Absolute {
                start: SampleTime::new(24_000).unwrap(),
            },
            ClipExtent::Samples { len: source_len },
            ClipContent::Audio(audio),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let project = Project::new(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![Track::with_clips(
                track_id,
                TrackKind::Audio,
                "Audio",
                vec![clip],
                TrackMixState::default(),
            )],
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/source.wav",
                "c".repeat(64),
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();

        let resampled = project.resample(96_000).unwrap();
        let (_, clip) = resampled.clip(clip_id).unwrap();
        let ClipContent::Audio(audio) = &clip.content else {
            panic!("audio content should remain audio");
        };

        assert_eq!(audio.source_start.get(), 96_000);
        assert_eq!(audio.source_len, 18_606_018);
        assert_eq!(audio.stretch, StretchMode::rate(1.25).unwrap());
        assert_eq!(audio.pitch_semitones, -4.5);
        assert!(audio.looped);
        assert_eq!(clip.extent, ClipExtent::Samples { len: 18_606_018 });
        assert_eq!(
            clip.placement,
            ClipPlacement::Absolute {
                start: SampleTime::new(48_000).unwrap()
            }
        );

        let round_trip = resampled.resample(48_000).unwrap();
        let (_, clip) = round_trip.clip(clip_id).unwrap();
        let ClipContent::Audio(audio) = &clip.content else {
            panic!("audio content should remain audio");
        };
        assert_eq!(audio.source_start, source_start);
        assert_eq!(audio.source_len, source_len);

        let resampled_44_1 = project.resample(44_100).unwrap();
        let (_, clip) = resampled_44_1.clip(clip_id).unwrap();
        let ClipContent::Audio(audio) = &clip.content else {
            panic!("audio content should remain audio");
        };
        assert_eq!(audio.source_start.get(), 44_100);
        assert_eq!(audio.source_len, 8_547_140);
        assert_eq!(clip.extent, ClipExtent::Samples { len: 8_547_140 });
    }

    #[test]
    fn resample_updates_only_absolute_marker_automation_and_intent_samples() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(901));
        let track_id = TrackId::from_uuid(Uuid::from_u128(902));
        let absolute_lane_id = AutomationLaneId::from_uuid(Uuid::from_u128(903));
        let musical_lane_id = AutomationLaneId::from_uuid(Uuid::from_u128(904));
        let absolute_point = AutomationPoint {
            at: ClipPlacement::Absolute {
                start: SampleTime::new(48_000).unwrap(),
            },
            value: 0.25,
            curve: CurveShape::Hold,
        };
        let musical_point = AutomationPoint {
            at: ClipPlacement::Musical {
                start: BeatTick::new(960).unwrap(),
            },
            value: 0.75,
            curve: CurveShape::Linear,
        };
        let mut absolute_lane = AutomationLane::placeholder(absolute_lane_id);
        absolute_lane.timebase = AutomationTimebase::AbsoluteSample;
        absolute_lane.points = vec![absolute_point];
        let mut musical_lane = AutomationLane::placeholder(musical_lane_id);
        musical_lane.points = vec![musical_point];
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Audio",
            Vec::new(),
            Vec::new(),
            vec![absolute_lane, musical_lane],
            TrackMixState::default(),
        );
        let absolute_marker = Marker {
            id: MarkerId::from_uuid(Uuid::from_u128(905)),
            name: "absolute".to_owned(),
            position: ClipPlacement::Absolute {
                start: SampleTime::new(24_000).unwrap(),
            },
        };
        let musical_marker = Marker {
            id: MarkerId::from_uuid(Uuid::from_u128(906)),
            name: "musical".to_owned(),
            position: ClipPlacement::Musical {
                start: BeatTick::new(1_920).unwrap(),
            },
        };
        let intent = CreativeIntent::new(
            CreativeIntentId::from_uuid(Uuid::from_u128(907)),
            IntentScope::Section {
                track: Some(track_id),
                start_sample: 48_000,
                end_sample: 144_000,
            },
            IntentStatement {
                text: "section".to_owned(),
                timestamp_ms: 1,
            },
        );
        let project = Project::with_markers_and_creative_intents(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
            vec![absolute_marker.clone(), musical_marker.clone()],
            vec![intent],
        )
        .unwrap();

        let resampled = project.resample(96_000).unwrap();
        let track = &resampled.tracks()[0];
        let absolute_lane = track
            .automation()
            .iter()
            .find(|lane| lane.id() == absolute_lane_id)
            .unwrap();
        let musical_lane = track
            .automation()
            .iter()
            .find(|lane| lane.id() == musical_lane_id)
            .unwrap();
        assert_eq!(
            absolute_lane.points()[0].at,
            ClipPlacement::Absolute {
                start: SampleTime::new(96_000).unwrap()
            }
        );
        assert_eq!(absolute_lane.points()[0].value, absolute_point.value);
        assert_eq!(absolute_lane.points()[0].curve, absolute_point.curve);
        assert_eq!(musical_lane.points(), &[musical_point]);
        assert_eq!(
            resampled.markers()[0].position,
            ClipPlacement::Absolute {
                start: SampleTime::new(48_000).unwrap()
            }
        );
        assert_eq!(resampled.markers()[1], musical_marker);
        assert_eq!(
            resampled.creative_intents()[0].scope(),
            &IntentScope::Section {
                track: Some(track_id),
                start_sample: 96_000,
                end_sample: 288_000,
            }
        );

        let resampled_44_1 = project.resample(44_100).unwrap();
        assert_eq!(
            resampled_44_1.markers()[0].position,
            ClipPlacement::Absolute {
                start: SampleTime::new(22_050).unwrap()
            }
        );
        assert_eq!(resampled_44_1.markers()[1], musical_marker);
        assert_eq!(
            resampled_44_1.creative_intents()[0].scope(),
            &IntentScope::Section {
                track: Some(track_id),
                start_sample: 44_100,
                end_sample: 132_300,
            }
        );
    }

    #[test]
    fn sample_rate_integer_scaling_preserves_large_values_and_rounds_half_away() {
        let large_i64 = 9_007_199_254_741_111_i64;
        let large_u64 = 9_007_199_254_741_111_u64;
        assert_eq!(rescale_sample_i64(large_i64, 1, 2).unwrap(), large_i64 * 2);
        assert_eq!(rescale_sample_u64(large_u64, 1, 2).unwrap(), large_u64 * 2);
        assert_eq!(rescale_sample_i64(1, 2, 1).unwrap(), 1);
        assert_eq!(rescale_sample_i64(-1, 2, 1).unwrap(), -1);
        assert_eq!(rescale_sample_u64(1, 2, 1).unwrap(), 1);
    }

    #[test]
    fn sample_rate_integer_scaling_reports_overflow() {
        let overflow = TimeModelError::ArithmeticOverflow { kind: "SampleTime" };
        assert_eq!(
            rescale_sample_i64(i64::MAX, 48_000, u32::MAX),
            Err(overflow.clone())
        );
        assert_eq!(
            rescale_sample_u64(u64::MAX, 48_000, u32::MAX),
            Err(overflow)
        );
    }

    #[test]
    fn resample_rejects_intent_section_overflow() {
        let project_id = ProjectId::from_uuid(Uuid::from_u128(951));
        let intent = CreativeIntent::new(
            CreativeIntentId::from_uuid(Uuid::from_u128(952)),
            IntentScope::Section {
                track: None,
                start_sample: u64::MAX - 1,
                end_sample: u64::MAX,
            },
            IntentStatement {
                text: "overflow".to_owned(),
                timestamp_ms: 1,
            },
        );
        let project = Project::with_creative_intents(
            ProjectMeta::new(
                1,
                project_id,
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
            vec![intent],
        )
        .unwrap();

        assert_eq!(
            project.resample(u32::MAX),
            Err(ProjectError::Time(TimeModelError::ArithmeticOverflow {
                kind: "SampleTime"
            }))
        );
    }
}
