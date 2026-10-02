//! Integer timeline domains and tempo-map conversion.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// v3.2 §1.2: musical ticks per quarter note.
pub const TICKS_PER_QUARTER: i64 = 960_000;

/// Errors raised while constructing or editing the v3.2 §1 time model.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum TimeModelError {
    /// A timeline value was negative.
    #[error("{kind} must be non-negative, got {value}")]
    NegativeTime {
        /// Name of the rejected time type.
        kind: &'static str,
        /// Rejected raw value.
        value: i64,
    },
    /// Integer timeline arithmetic overflowed.
    #[error("{kind} arithmetic overflow")]
    ArithmeticOverflow {
        /// Name of the time type that overflowed.
        kind: &'static str,
    },
    /// A sample rate of zero was supplied.
    #[error("sample rate must be greater than zero")]
    ZeroSampleRate,
    /// A tempo value was non-finite or not positive.
    #[error("tempo must be finite and greater than zero, got {0}")]
    InvalidTempo(f64),
    /// A tempo-change identifier was already present.
    #[error("tempo change {0:?} already exists")]
    DuplicateTempoChange(TempoChangeId),
    /// A referenced tempo change did not exist.
    #[error("tempo change {0:?} was not found")]
    TempoChangeNotFound(TempoChangeId),
    /// Two tempo changes cannot occupy the same musical position.
    #[error("a tempo change already exists at beat tick {0}")]
    DuplicateTempoPosition(i64),
    /// The mandatory change at musical origin cannot be moved or removed.
    #[error("the tempo change at beat 0 cannot be moved or deleted")]
    CannotMoveOrDeleteInitialTempo,
    /// A tempo map contained no segments.
    #[error("tempo map must contain at least one segment")]
    EmptyTempoMap,
    /// The first segment did not anchor both domains at zero.
    #[error("tempo map must start at beat 0 and sample 0")]
    TempoMapMustStartAtZero,
    /// Segment beat anchors were not strictly increasing.
    #[error("tempo segment {index} does not have a strictly increasing beat anchor")]
    BeatSegmentsNotOrdered {
        /// Index of the invalid segment.
        index: usize,
    },
    /// Segment sample anchors moved backwards.
    #[error("tempo segment {index} moves backwards in sample time")]
    SampleSegmentsNotOrdered {
        /// Index of the invalid segment.
        index: usize,
    },
    /// A segment sample anchor was inconsistent with the preceding segment.
    #[error(
        "tempo segment {index} has sample anchor {actual}, expected {expected} from the prior segment"
    )]
    DiscontinuousSampleAnchor {
        /// Index of the invalid segment.
        index: usize,
        /// Sample anchor implied by the preceding segment.
        expected: i64,
        /// Supplied sample anchor.
        actual: i64,
    },
}

/// v3.2 §1.2: non-negative musical time at `TICKS_PER_QUARTER` resolution.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(try_from = "i64", into = "i64")]
pub struct BeatTick(i64);

impl BeatTick {
    /// The timeline origin.
    pub const ZERO: Self = Self(0);

    /// Constructs a validated musical time.
    pub const fn new(value: i64) -> Result<Self, TimeModelError> {
        if value < 0 {
            return Err(TimeModelError::NegativeTime {
                kind: "BeatTick",
                value,
            });
        }
        Ok(Self(value))
    }

    /// Returns the integer tick value.
    pub const fn get(self) -> i64 {
        self.0
    }

    /// Re-validates this value at an API boundary.
    pub const fn validate(self) -> Result<(), TimeModelError> {
        if self.0 < 0 {
            return Err(TimeModelError::NegativeTime {
                kind: "BeatTick",
                value: self.0,
            });
        }
        Ok(())
    }

    /// Adds a signed tick delta without permitting a negative result.
    pub const fn checked_add(self, delta: i64) -> Result<Self, TimeModelError> {
        match self.0.checked_add(delta) {
            Some(value) => Self::new(value),
            None => Err(TimeModelError::ArithmeticOverflow { kind: "BeatTick" }),
        }
    }
}

impl TryFrom<i64> for BeatTick {
    type Error = TimeModelError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<BeatTick> for i64 {
    fn from(value: BeatTick) -> Self {
        value.get()
    }
}

/// v3.2 §1.2: non-negative absolute sample position at the project sample rate.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(try_from = "i64", into = "i64")]
pub struct SampleTime(i64);

impl SampleTime {
    /// The timeline origin.
    pub const ZERO: Self = Self(0);

    /// Constructs a validated absolute sample position.
    pub const fn new(value: i64) -> Result<Self, TimeModelError> {
        if value < 0 {
            return Err(TimeModelError::NegativeTime {
                kind: "SampleTime",
                value,
            });
        }
        Ok(Self(value))
    }

    /// Returns the integer sample position.
    pub const fn get(self) -> i64 {
        self.0
    }

    /// Re-validates this value at an API boundary.
    pub const fn validate(self) -> Result<(), TimeModelError> {
        if self.0 < 0 {
            return Err(TimeModelError::NegativeTime {
                kind: "SampleTime",
                value: self.0,
            });
        }
        Ok(())
    }

    /// Adds a signed sample delta without permitting a negative result.
    pub const fn checked_add(self, delta: i64) -> Result<Self, TimeModelError> {
        match self.0.checked_add(delta) {
            Some(value) => Self::new(value),
            None => Err(TimeModelError::ArithmeticOverflow { kind: "SampleTime" }),
        }
    }
}

impl TryFrom<i64> for SampleTime {
    type Error = TimeModelError;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<SampleTime> for i64 {
    fn from(value: SampleTime) -> Self {
        value.get()
    }
}

/// v3.1 A.2: supported tempo interpolation mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TempoCurve {
    /// Constant BPM until the next segment.
    #[default]
    Constant,
}

/// Stable opaque identifier for one editable tempo change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct TempoChangeId(Uuid);

impl TempoChangeId {
    /// Creates an identifier from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

fn legacy_tempo_id(start_beat: BeatTick) -> TempoChangeId {
    TempoChangeId::from_uuid(Uuid::from_u128(start_beat.get() as u128))
}

/// v3.1 A.2 / v3.2 §1.4: one anchored section of a tempo map.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TempoSegment {
    id: TempoChangeId,
    start_beat: BeatTick,
    start_sample: SampleTime,
    bpm: f64,
    curve: TempoCurve,
}

impl TempoSegment {
    /// Creates a constant-tempo segment with explicit beat and sample anchors.
    pub fn new(
        start_beat: BeatTick,
        start_sample: SampleTime,
        bpm: f64,
    ) -> Result<Self, TimeModelError> {
        if !bpm.is_finite() || bpm <= 0.0 {
            return Err(TimeModelError::InvalidTempo(bpm));
        }
        Ok(Self {
            id: legacy_tempo_id(start_beat),
            start_beat,
            start_sample,
            bpm,
            curve: TempoCurve::Constant,
        })
    }

    /// Creates a constant-tempo segment with an explicit stable edit identifier.
    pub fn with_id(
        id: TempoChangeId,
        start_beat: BeatTick,
        start_sample: SampleTime,
        bpm: f64,
    ) -> Result<Self, TimeModelError> {
        let mut segment = Self::new(start_beat, start_sample, bpm)?;
        segment.id = id;
        Ok(segment)
    }

    /// Returns the stable tempo-change identifier.
    pub const fn id(&self) -> TempoChangeId {
        self.id
    }

    /// Returns the segment's musical anchor.
    pub const fn start_beat(&self) -> BeatTick {
        self.start_beat
    }

    /// Returns the persisted absolute sample anchor.
    pub const fn start_sample(&self) -> SampleTime {
        self.start_sample
    }

    /// Returns the constant tempo in beats per minute.
    pub const fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Returns the interpolation mode.
    pub const fn curve(&self) -> TempoCurve {
        self.curve
    }
}

#[derive(Deserialize)]
struct TempoSegmentRepr {
    #[serde(default)]
    id: Option<TempoChangeId>,
    start_beat: BeatTick,
    start_sample: SampleTime,
    bpm: f64,
    curve: TempoCurve,
}

impl<'de> Deserialize<'de> for TempoSegment {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let repr = TempoSegmentRepr::deserialize(deserializer)?;
        if repr.curve != TempoCurve::Constant {
            return Err(serde::de::Error::custom("unsupported tempo curve"));
        }
        Self::with_id(
            repr.id.unwrap_or_else(|| legacy_tempo_id(repr.start_beat)),
            repr.start_beat,
            repr.start_sample,
            repr.bpm,
        )
        .map_err(serde::de::Error::custom)
    }
}

/// v3.1 A.2 / v3.2 §1.4: ordered tempo segments for one project sample rate.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct TempoMap {
    sample_rate: u32,
    segments: Vec<TempoSegment>,
}

impl TempoMap {
    /// Creates and validates an anchored tempo map.
    pub fn new(sample_rate: u32, segments: Vec<TempoSegment>) -> Result<Self, TimeModelError> {
        if sample_rate == 0 {
            return Err(TimeModelError::ZeroSampleRate);
        }
        let Some(first) = segments.first() else {
            return Err(TimeModelError::EmptyTempoMap);
        };
        if first.start_beat != BeatTick::ZERO || first.start_sample != SampleTime::ZERO {
            return Err(TimeModelError::TempoMapMustStartAtZero);
        }

        for (index, segment) in segments.iter().enumerate() {
            if segments[..index]
                .iter()
                .any(|candidate| candidate.id == segment.id)
            {
                return Err(TimeModelError::DuplicateTempoChange(segment.id));
            }
        }

        for (index, pair) in segments.windows(2).enumerate() {
            let previous = &pair[0];
            let current = &pair[1];
            let current_index = index + 1;
            if current.start_beat <= previous.start_beat {
                return Err(TimeModelError::BeatSegmentsNotOrdered {
                    index: current_index,
                });
            }
            if current.start_sample < previous.start_sample {
                return Err(TimeModelError::SampleSegmentsNotOrdered {
                    index: current_index,
                });
            }
            let delta_ticks = current.start_beat.get() - previous.start_beat.get();
            let expected = previous.start_sample.get().saturating_add(round_to_i64(
                delta_ticks as f64 * samples_per_tick(sample_rate, previous.bpm),
            ));
            if current.start_sample.get() != expected {
                return Err(TimeModelError::DiscontinuousSampleAnchor {
                    index: current_index,
                    expected,
                    actual: current.start_sample.get(),
                });
            }
        }

        Ok(Self {
            sample_rate,
            segments,
        })
    }

    /// Creates a one-segment constant-tempo map.
    pub fn constant(sample_rate: u32, bpm: f64) -> Result<Self, TimeModelError> {
        Self::new(
            sample_rate,
            vec![TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, bpm)?],
        )
    }

    /// Returns the project sample rate.
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Resamples the tempo map to a new sample rate, recalculating all segment sample anchors.
    pub fn resample(&self, new_sample_rate: u32) -> Result<Self, TimeModelError> {
        if new_sample_rate == 0 {
            return Err(TimeModelError::ZeroSampleRate);
        }
        let mut new_segments: Vec<TempoSegment> = Vec::new();

        for segment in &self.segments {
            // Anchor on the previous rounded anchor exactly as `TempoMap::new`
            // validates. Rounding a running float total instead drifts by a
            // sample once enough segments accumulate fractional parts.
            let start_sample = match new_segments.last() {
                None => SampleTime::ZERO,
                Some(previous) => {
                    let delta_ticks = segment.start_beat.get() - previous.start_beat.get();
                    SampleTime::new(previous.start_sample.get().saturating_add(round_to_i64(
                        delta_ticks as f64 * samples_per_tick(new_sample_rate, previous.bpm),
                    )))?
                }
            };

            new_segments.push(TempoSegment::with_id(
                segment.id,
                segment.start_beat,
                start_sample,
                segment.bpm,
            )?);
        }

        TempoMap::new(new_sample_rate, new_segments)
    }

    /// Returns the anchored segments in ascending beat order.
    pub fn segments(&self) -> &[TempoSegment] {
        &self.segments
    }

    /// Adds an identified step tempo change and re-anchors all following samples.
    pub fn add_change(
        &self,
        id: TempoChangeId,
        position: BeatTick,
        bpm: f64,
    ) -> Result<Self, TimeModelError> {
        if self.segments.iter().any(|segment| segment.id == id) {
            return Err(TimeModelError::DuplicateTempoChange(id));
        }
        if self
            .segments
            .iter()
            .any(|segment| segment.start_beat == position)
        {
            return Err(TimeModelError::DuplicateTempoPosition(position.get()));
        }
        let mut changes = self.editable_changes();
        changes.push((id, position, bpm));
        Self::from_changes(self.sample_rate, changes)
    }

    /// Moves a non-origin tempo change and re-anchors all following samples.
    pub fn move_change(
        &self,
        id: TempoChangeId,
        position: BeatTick,
    ) -> Result<Self, TimeModelError> {
        let mut changes = self.editable_changes();
        let Some(index) = changes.iter().position(|change| change.0 == id) else {
            return Err(TimeModelError::TempoChangeNotFound(id));
        };
        if changes[index].1 == BeatTick::ZERO {
            return Err(TimeModelError::CannotMoveOrDeleteInitialTempo);
        }
        if changes
            .iter()
            .enumerate()
            .any(|(candidate, change)| candidate != index && change.1 == position)
        {
            return Err(TimeModelError::DuplicateTempoPosition(position.get()));
        }
        changes[index].1 = position;
        Self::from_changes(self.sample_rate, changes)
    }

    /// Updates one tempo change BPM and re-anchors all following samples.
    pub fn set_change_bpm(&self, id: TempoChangeId, bpm: f64) -> Result<Self, TimeModelError> {
        let mut changes = self.editable_changes();
        let Some(change) = changes.iter_mut().find(|change| change.0 == id) else {
            return Err(TimeModelError::TempoChangeNotFound(id));
        };
        change.2 = bpm;
        Self::from_changes(self.sample_rate, changes)
    }

    /// Removes a non-origin tempo change and re-anchors all following samples.
    pub fn delete_change(&self, id: TempoChangeId) -> Result<Self, TimeModelError> {
        let mut changes = self.editable_changes();
        let Some(index) = changes.iter().position(|change| change.0 == id) else {
            return Err(TimeModelError::TempoChangeNotFound(id));
        };
        if changes[index].1 == BeatTick::ZERO {
            return Err(TimeModelError::CannotMoveOrDeleteInitialTempo);
        }
        changes.remove(index);
        Self::from_changes(self.sample_rate, changes)
    }

    /// Changes the origin BPM while preserving every later tempo change.
    pub fn set_initial_bpm(&self, bpm: f64) -> Result<Self, TimeModelError> {
        let mut changes = self.editable_changes();
        changes[0].2 = bpm;
        Self::from_changes(self.sample_rate, changes)
    }

    fn editable_changes(&self) -> Vec<(TempoChangeId, BeatTick, f64)> {
        self.segments
            .iter()
            .map(|segment| (segment.id, segment.start_beat, segment.bpm))
            .collect()
    }

    fn from_changes(
        sample_rate: u32,
        mut changes: Vec<(TempoChangeId, BeatTick, f64)>,
    ) -> Result<Self, TimeModelError> {
        changes.sort_by_key(|change| change.1);
        let mut segments: Vec<TempoSegment> = Vec::with_capacity(changes.len());
        for (id, beat, bpm) in changes {
            let start_sample = segments.last().map_or(SampleTime::ZERO, |previous| {
                let ticks = beat.get() - previous.start_beat.get();
                let samples =
                    round_to_i64(ticks as f64 * samples_per_tick(sample_rate, previous.bpm));
                SampleTime(previous.start_sample.get().saturating_add(samples))
            });
            segments.push(TempoSegment::with_id(id, beat, start_sample, bpm)?);
        }
        Self::new(sample_rate, segments)
    }

    /// v3.1 A.2 / v3.2 §1.4: resolves musical time to an absolute sample.
    ///
    /// This Rust implementation is the sole canonical beat-to-sample conversion.
    /// UI, Tool API, persistence, and foreign-language code must consume converted
    /// values instead of porting this formula.
    pub fn beat_to_sample(&self, beat: BeatTick) -> SampleTime {
        let segment = self.segment_containing_beat(beat);
        let delta_ticks = beat.get() - segment.start_beat.get();
        let offset =
            round_to_i64(delta_ticks as f64 * samples_per_tick(self.sample_rate, segment.bpm));
        SampleTime(segment.start_sample.get().saturating_add(offset))
    }

    /// v3.1 A.2 / v3.2 §1.4: quantizes an absolute sample to the nearest tick.
    ///
    /// This Rust implementation is the sole canonical sample-to-beat conversion.
    /// Rounding is round-half-away-from-zero through `f64::round`.
    pub fn sample_to_beat(&self, sample: SampleTime) -> BeatTick {
        let segment = self.segment_containing_sample(sample);
        let delta_samples = sample.get() - segment.start_sample.get();
        let ticks_per_sample = 1.0 / samples_per_tick(self.sample_rate, segment.bpm);
        let offset = round_to_i64(delta_samples as f64 * ticks_per_sample);
        BeatTick(segment.start_beat.get().saturating_add(offset))
    }

    fn segment_containing_beat(&self, beat: BeatTick) -> &TempoSegment {
        let index = self
            .segments
            .partition_point(|segment| segment.start_beat <= beat)
            .saturating_sub(1);
        &self.segments[index]
    }

    fn segment_containing_sample(&self, sample: SampleTime) -> &TempoSegment {
        let index = self
            .segments
            .partition_point(|segment| segment.start_sample <= sample)
            .saturating_sub(1);
        &self.segments[index]
    }
}

#[derive(Deserialize)]
struct TempoMapRepr {
    sample_rate: u32,
    segments: Vec<TempoSegment>,
}

impl<'de> Deserialize<'de> for TempoMap {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let repr = TempoMapRepr::deserialize(deserializer)?;
        Self::new(repr.sample_rate, repr.segments).map_err(serde::de::Error::custom)
    }
}

fn samples_per_tick(sample_rate: u32, bpm: f64) -> f64 {
    (f64::from(sample_rate) * 60.0) / (bpm * TICKS_PER_QUARTER as f64)
}

fn round_to_i64(value: f64) -> i64 {
    value.round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_to_sample_rounds_positive_half_away_from_zero() {
        let map = TempoMap::constant(48_000, 6.0).unwrap();
        assert_eq!(map.beat_to_sample(BeatTick::new(1).unwrap()).get(), 1);
        assert_eq!(map.beat_to_sample(BeatTick::new(3).unwrap()).get(), 2);
    }

    #[test]
    fn sample_to_beat_rounds_positive_half_away_from_zero() {
        let map = TempoMap::constant(48_000, 1.5).unwrap();
        assert_eq!(map.sample_to_beat(SampleTime::new(1).unwrap()).get(), 1);
        assert_eq!(map.sample_to_beat(SampleTime::new(3).unwrap()).get(), 2);
    }

    #[test]
    fn segment_anchor_contains_rounding_error() {
        let first = TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 123.0).unwrap();
        let boundary_beat = BeatTick::new(960_000).unwrap();
        let first_map = TempoMap::new(48_000, vec![first.clone()]).unwrap();
        let boundary_sample = first_map.beat_to_sample(boundary_beat);
        let second = TempoSegment::new(boundary_beat, boundary_sample, 97.0).unwrap();
        let map = TempoMap::new(48_000, vec![first, second]).unwrap();

        assert_eq!(map.beat_to_sample(boundary_beat), boundary_sample);
        assert_eq!(map.sample_to_beat(boundary_sample), boundary_beat);
    }

    #[test]
    fn resample_anchors_validate_for_many_fractional_segments() {
        // Tempo map of a production song whose 48 kHz -> 96 kHz resample used to
        // fail validation with a one-sample anchor drift.
        let mut map = TempoMap::constant(48_000, 76.0).unwrap();
        for (beat, bpm) in [
            (15360000, 170.0),
            (46080000, 208.0),
            (184320000, 190.0),
            (233280000, 116.0),
            (279360000, 140.0),
            (325440000, 208.0),
            (371520000, 180.0),
            (406080000, 208.0),
            (504000000, 120.0),
            (505920000, 100.0),
            (507840000, 80.0),
            (509760000, 64.0),
        ] {
            map = map
                .add_change(
                    TempoChangeId::from_uuid(uuid::Uuid::new_v4()),
                    BeatTick::new(beat).unwrap(),
                    bpm,
                )
                .unwrap();
        }
        for rate in [44_100, 88_200, 96_000, 192_000] {
            let resampled = map.resample(rate).unwrap();
            assert_eq!(resampled.sample_rate(), rate);
            assert_eq!(resampled.segments().len(), map.segments().len());
        }
    }

    #[test]
    fn serde_rejects_negative_time() {
        assert!(serde_json::from_str::<BeatTick>("-1").is_err());
        assert!(serde_json::from_str::<SampleTime>("-1").is_err());
    }
}
