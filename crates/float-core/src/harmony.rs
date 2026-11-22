//! Project-level harmony: key signatures, a chord track, and note-conforming rules.
//!
//! Harmony is musical metadata. Every position is a [`BeatTick`] on the project timeline,
//! so tempo and sample-rate changes never move a chord. Pitch is stored as a pitch class
//! (`0` = C … `11` = B); enharmonic spelling is a presentation concern derived from the
//! active key (see [`KeySignature::prefers_flats`]).
//!
//! The chord track is monophonic: chord events never overlap. A key signature applies
//! from its position until the next key signature. Both lists are kept sorted.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::BeatTick;

/// Errors raised by harmony validation.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum HarmonyError {
    /// A pitch class was outside `0..=11`.
    #[error("pitch class must be in 0..=11, got {0}")]
    InvalidPitchClass(u8),
    /// A chord event had a non-positive length.
    #[error("chord {0:?} must have a positive length")]
    EmptyChord(ChordId),
    /// Two chord events overlapped on the monophonic chord track.
    #[error("chord {first:?} overlaps chord {second:?}")]
    OverlappingChords {
        /// Earlier chord.
        first: ChordId,
        /// Later chord that starts before the earlier chord ends.
        second: ChordId,
    },
    /// Two chord events shared an identifier.
    #[error("duplicate chord id {0:?}")]
    DuplicateChord(ChordId),
    /// Two key signatures shared an identifier.
    #[error("duplicate key signature id {0:?}")]
    DuplicateKeySignature(KeySignatureId),
    /// Two key signatures started at the same position.
    #[error("two key signatures start at tick {0}")]
    KeySignaturePositionConflict(i64),
    /// A chord symbol listed the same tension twice.
    #[error("chord tension {0:?} is listed more than once")]
    DuplicateTension(Tension),
    /// A replace range was empty or reversed.
    #[error("harmony range must have start < end")]
    InvalidRange,
}

/// Stable identifier of one chord event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ChordId(Uuid);

impl ChordId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// Stable identifier of one key signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct KeySignatureId(Uuid);

impl KeySignatureId {
    /// Creates an ID from an already allocated UUID.
    pub const fn from_uuid(value: Uuid) -> Self {
        Self(value)
    }

    /// Returns the underlying UUID.
    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

/// Scale (mode) of a key signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// Ionian / major.
    Major,
    /// Aeolian / natural minor.
    NaturalMinor,
    /// Harmonic minor.
    HarmonicMinor,
    /// Ascending melodic minor.
    MelodicMinor,
    /// Dorian mode.
    Dorian,
    /// Phrygian mode.
    Phrygian,
    /// Lydian mode.
    Lydian,
    /// Mixolydian mode.
    Mixolydian,
    /// Locrian mode.
    Locrian,
    /// Major pentatonic.
    MajorPentatonic,
    /// Minor pentatonic.
    MinorPentatonic,
    /// Minor blues (minor pentatonic plus the flat fifth).
    Blues,
    /// Whole-tone scale.
    WholeTone,
    /// All twelve pitch classes; conforming to it never moves a note.
    Chromatic,
}

impl ScaleMode {
    /// Every scale mode in presentation order.
    pub const ALL: [ScaleMode; 14] = [
        ScaleMode::Major,
        ScaleMode::NaturalMinor,
        ScaleMode::HarmonicMinor,
        ScaleMode::MelodicMinor,
        ScaleMode::Dorian,
        ScaleMode::Phrygian,
        ScaleMode::Lydian,
        ScaleMode::Mixolydian,
        ScaleMode::Locrian,
        ScaleMode::MajorPentatonic,
        ScaleMode::MinorPentatonic,
        ScaleMode::Blues,
        ScaleMode::WholeTone,
        ScaleMode::Chromatic,
    ];

    /// Semitone offsets from the tonic, ascending, starting with `0`.
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            ScaleMode::Major => &[0, 2, 4, 5, 7, 9, 11],
            ScaleMode::NaturalMinor => &[0, 2, 3, 5, 7, 8, 10],
            ScaleMode::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            ScaleMode::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            ScaleMode::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            ScaleMode::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            ScaleMode::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            ScaleMode::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            ScaleMode::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            ScaleMode::MajorPentatonic => &[0, 2, 4, 7, 9],
            ScaleMode::MinorPentatonic => &[0, 3, 5, 7, 10],
            ScaleMode::Blues => &[0, 3, 5, 6, 7, 10],
            ScaleMode::WholeTone => &[0, 2, 4, 6, 8, 10],
            ScaleMode::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }

    /// Offset of the relative major's tonic, used to pick sharp or flat spelling.
    const fn relative_major_offset(self) -> u8 {
        match self {
            ScaleMode::Major
            | ScaleMode::MajorPentatonic
            | ScaleMode::WholeTone
            | ScaleMode::Chromatic => 0,
            ScaleMode::NaturalMinor
            | ScaleMode::HarmonicMinor
            | ScaleMode::MelodicMinor
            | ScaleMode::MinorPentatonic
            | ScaleMode::Blues => 3,
            ScaleMode::Dorian => 10,
            ScaleMode::Phrygian => 8,
            ScaleMode::Lydian => 7,
            ScaleMode::Mixolydian => 5,
            ScaleMode::Locrian => 1,
        }
    }
}

/// One key signature on the project timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeySignature {
    /// Stable identifier.
    pub id: KeySignatureId,
    /// Musical start on the project timeline; applies until the next key signature.
    #[schemars(with = "i64", range(min = 0))]
    pub position: BeatTick,
    /// Tonic pitch class, `0` = C … `11` = B.
    #[schemars(range(min = 0, max = 11))]
    pub tonic: u8,
    /// Scale mode.
    pub mode: ScaleMode,
}

impl KeySignature {
    /// Returns the pitch classes of the scale, ascending from the tonic.
    pub fn pitch_classes(&self) -> Vec<u8> {
        self.mode
            .intervals()
            .iter()
            .map(|interval| (self.tonic + interval) % 12)
            .collect()
    }

    /// Returns whether `pitch_class` belongs to the scale.
    pub fn contains(&self, pitch_class: u8) -> bool {
        let offset = (pitch_class % 12 + 12 - self.tonic) % 12;
        self.mode.intervals().contains(&offset)
    }

    /// Returns whether note names in this key read better with flats.
    pub fn prefers_flats(&self) -> bool {
        let major_tonic = (self.tonic + self.mode.relative_major_offset()) % 12;
        // F, Bb, Eb, Ab, Db, Gb majors are written with flats.
        matches!(major_tonic, 5 | 10 | 3 | 8 | 1 | 6)
    }
}

/// Basic chord quality (triad or seventh family).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChordQuality {
    /// Major triad.
    Major,
    /// Minor triad.
    Minor,
    /// Diminished triad.
    Diminished,
    /// Augmented triad.
    Augmented,
    /// Suspended second.
    Sus2,
    /// Suspended fourth.
    Sus4,
    /// Root and fifth only.
    Power,
    /// Major sixth.
    Major6,
    /// Minor sixth.
    Minor6,
    /// Dominant seventh.
    Dominant7,
    /// Major seventh.
    Major7,
    /// Minor seventh.
    Minor7,
    /// Minor triad with major seventh.
    MinorMajor7,
    /// Half-diminished (minor seventh flat five).
    HalfDiminished7,
    /// Fully diminished seventh.
    Diminished7,
    /// Augmented seventh.
    Augmented7,
    /// Dominant seventh with suspended fourth.
    Dominant7Sus4,
}

impl ChordQuality {
    /// Every chord quality in presentation order.
    pub const ALL: [ChordQuality; 17] = [
        ChordQuality::Major,
        ChordQuality::Minor,
        ChordQuality::Diminished,
        ChordQuality::Augmented,
        ChordQuality::Sus2,
        ChordQuality::Sus4,
        ChordQuality::Power,
        ChordQuality::Major6,
        ChordQuality::Minor6,
        ChordQuality::Dominant7,
        ChordQuality::Major7,
        ChordQuality::Minor7,
        ChordQuality::MinorMajor7,
        ChordQuality::HalfDiminished7,
        ChordQuality::Diminished7,
        ChordQuality::Augmented7,
        ChordQuality::Dominant7Sus4,
    ];

    /// Semitone offsets of the chord tones from the root, ascending.
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            ChordQuality::Major => &[0, 4, 7],
            ChordQuality::Minor => &[0, 3, 7],
            ChordQuality::Diminished => &[0, 3, 6],
            ChordQuality::Augmented => &[0, 4, 8],
            ChordQuality::Sus2 => &[0, 2, 7],
            ChordQuality::Sus4 => &[0, 5, 7],
            ChordQuality::Power => &[0, 7],
            ChordQuality::Major6 => &[0, 4, 7, 9],
            ChordQuality::Minor6 => &[0, 3, 7, 9],
            ChordQuality::Dominant7 => &[0, 4, 7, 10],
            ChordQuality::Major7 => &[0, 4, 7, 11],
            ChordQuality::Minor7 => &[0, 3, 7, 10],
            ChordQuality::MinorMajor7 => &[0, 3, 7, 11],
            ChordQuality::HalfDiminished7 => &[0, 3, 6, 10],
            ChordQuality::Diminished7 => &[0, 3, 6, 9],
            ChordQuality::Augmented7 => &[0, 4, 8, 10],
            ChordQuality::Dominant7Sus4 => &[0, 5, 7, 10],
        }
    }

    /// Lead-sheet suffix written after the root (for example `m7`).
    pub const fn suffix(self) -> &'static str {
        match self {
            ChordQuality::Major => "",
            ChordQuality::Minor => "m",
            ChordQuality::Diminished => "dim",
            ChordQuality::Augmented => "aug",
            ChordQuality::Sus2 => "sus2",
            ChordQuality::Sus4 => "sus4",
            ChordQuality::Power => "5",
            ChordQuality::Major6 => "6",
            ChordQuality::Minor6 => "m6",
            ChordQuality::Dominant7 => "7",
            ChordQuality::Major7 => "maj7",
            ChordQuality::Minor7 => "m7",
            ChordQuality::MinorMajor7 => "m(maj7)",
            ChordQuality::HalfDiminished7 => "m7b5",
            ChordQuality::Diminished7 => "dim7",
            ChordQuality::Augmented7 => "aug7",
            ChordQuality::Dominant7Sus4 => "7sus4",
        }
    }
}

/// Upper-structure tension added on top of a chord quality.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Tension {
    /// Flat ninth.
    Flat9,
    /// Ninth.
    Nine,
    /// Sharp ninth.
    Sharp9,
    /// Eleventh.
    Eleven,
    /// Sharp eleventh.
    Sharp11,
    /// Flat thirteenth.
    Flat13,
    /// Thirteenth.
    Thirteen,
}

impl Tension {
    /// Semitone offset from the root, reduced to one octave.
    pub const fn pitch_offset(self) -> u8 {
        match self {
            Tension::Flat9 => 1,
            Tension::Nine => 2,
            Tension::Sharp9 => 3,
            Tension::Eleven => 5,
            Tension::Sharp11 => 6,
            Tension::Flat13 => 8,
            Tension::Thirteen => 9,
        }
    }

    /// Lead-sheet label.
    pub const fn label(self) -> &'static str {
        match self {
            Tension::Flat9 => "b9",
            Tension::Nine => "9",
            Tension::Sharp9 => "#9",
            Tension::Eleven => "11",
            Tension::Sharp11 => "#11",
            Tension::Flat13 => "b13",
            Tension::Thirteen => "13",
        }
    }
}

/// One chord symbol: root, quality, optional tensions and optional slash bass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChordSymbol {
    /// Root pitch class, `0` = C … `11` = B.
    #[schemars(range(min = 0, max = 11))]
    pub root: u8,
    /// Basic chord quality.
    pub quality: ChordQuality,
    /// Added tensions, each at most once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tensions: Vec<Tension>,
    /// Slash-bass pitch class when it differs from the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 11))]
    pub bass: Option<u8>,
}

impl ChordSymbol {
    /// Creates a validated chord symbol without tensions or slash bass.
    pub fn new(root: u8, quality: ChordQuality) -> Result<Self, HarmonyError> {
        let symbol = Self {
            root,
            quality,
            tensions: Vec::new(),
            bass: None,
        };
        symbol.validate()?;
        Ok(symbol)
    }

    /// Validates pitch classes and tension uniqueness.
    pub fn validate(&self) -> Result<(), HarmonyError> {
        validate_pitch_class(self.root)?;
        if let Some(bass) = self.bass {
            validate_pitch_class(bass)?;
        }
        for (index, tension) in self.tensions.iter().enumerate() {
            if self.tensions[..index].contains(tension) {
                return Err(HarmonyError::DuplicateTension(*tension));
            }
        }
        Ok(())
    }

    /// Distinct pitch classes of chord tones and tensions (bass excluded), root first.
    pub fn pitch_classes(&self) -> Vec<u8> {
        let mut classes: Vec<u8> = Vec::with_capacity(8);
        let offsets = self
            .quality
            .intervals()
            .iter()
            .copied()
            .chain(self.tensions.iter().map(|tension| tension.pitch_offset()));
        for offset in offsets {
            let class = (self.root + offset) % 12;
            if !classes.contains(&class) {
                classes.push(class);
            }
        }
        classes
    }

    /// Returns the sounding bass pitch class (slash bass or root).
    pub fn bass_pitch_class(&self) -> u8 {
        self.bass.unwrap_or(self.root)
    }

    /// Lead-sheet name such as `Am7`, `G7(b9)` or `C/E`.
    pub fn name(&self, prefer_flats: bool) -> String {
        let mut name = String::from(pitch_class_name(self.root, prefer_flats));
        name.push_str(self.quality.suffix());
        if !self.tensions.is_empty() {
            let mut tensions = self.tensions.clone();
            tensions.sort();
            let labels: Vec<&str> = tensions.iter().map(|tension| tension.label()).collect();
            name.push('(');
            name.push_str(&labels.join(","));
            name.push(')');
        }
        if let Some(bass) = self.bass.filter(|bass| *bass != self.root) {
            name.push('/');
            name.push_str(pitch_class_name(bass, prefer_flats));
        }
        name
    }
}

/// One chord event on the chord track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChordEvent {
    /// Stable identifier.
    pub id: ChordId,
    /// Musical start on the project timeline.
    #[schemars(with = "i64", range(min = 0))]
    pub start: BeatTick,
    /// Musical duration; must be positive.
    #[schemars(with = "i64", range(min = 1))]
    pub length: BeatTick,
    /// Chord symbol.
    pub symbol: ChordSymbol,
}

impl ChordEvent {
    /// Exclusive musical end tick.
    pub fn end(&self) -> i64 {
        self.start.get().saturating_add(self.length.get())
    }

    /// Returns whether the event covers `tick`.
    pub fn covers(&self, tick: i64) -> bool {
        self.start.get() <= tick && tick < self.end()
    }

    /// Validates the event in isolation.
    pub fn validate(&self) -> Result<(), HarmonyError> {
        if self.length.get() <= 0 {
            return Err(HarmonyError::EmptyChord(self.id));
        }
        self.symbol.validate()
    }
}

/// Persisted harmony state: key signatures and the chord track.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Harmony {
    /// Key signatures, sorted by position.
    #[serde(default)]
    pub key_signatures: Vec<KeySignature>,
    /// Chord events, sorted by start and non-overlapping.
    #[serde(default)]
    pub chords: Vec<ChordEvent>,
}

impl Harmony {
    /// Returns whether no harmony is defined.
    pub fn is_empty(&self) -> bool {
        self.key_signatures.is_empty() && self.chords.is_empty()
    }

    /// Validates identifiers, pitch classes, ordering-independent overlap and conflicts.
    pub fn validate(&self) -> Result<(), HarmonyError> {
        for (index, key) in self.key_signatures.iter().enumerate() {
            validate_pitch_class(key.tonic)?;
            for other in &self.key_signatures[..index] {
                if other.id == key.id {
                    return Err(HarmonyError::DuplicateKeySignature(key.id));
                }
                if other.position == key.position {
                    return Err(HarmonyError::KeySignaturePositionConflict(
                        key.position.get(),
                    ));
                }
            }
        }
        for (index, chord) in self.chords.iter().enumerate() {
            chord.validate()?;
            for other in &self.chords[..index] {
                if other.id == chord.id {
                    return Err(HarmonyError::DuplicateChord(chord.id));
                }
                if other.start.get() < chord.end() && chord.start.get() < other.end() {
                    let (first, second) = if other.start <= chord.start {
                        (other.id, chord.id)
                    } else {
                        (chord.id, other.id)
                    };
                    return Err(HarmonyError::OverlappingChords { first, second });
                }
            }
        }
        Ok(())
    }

    /// Restores canonical ordering after an edit.
    pub fn sort(&mut self) {
        self.key_signatures.sort_by_key(|key| key.position);
        self.chords.sort_by_key(|chord| chord.start);
    }

    /// Returns the key signature in force at `tick`.
    ///
    /// Before the first key signature, the first one applies (a song is in one key from
    /// its first bar unless the user says otherwise).
    pub fn key_at(&self, tick: i64) -> Option<&KeySignature> {
        self.key_signatures
            .iter()
            .rev()
            .find(|key| key.position.get() <= tick)
            .or_else(|| self.key_signatures.first())
    }

    /// Returns the chord sounding at `tick`.
    pub fn chord_at(&self, tick: i64) -> Option<&ChordEvent> {
        self.chords.iter().find(|chord| chord.covers(tick))
    }
}

/// How notes are conformed to the harmony.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HarmonyFollowMode {
    /// Move each note to the nearest tone of the key signature in force.
    Scale,
    /// Move each note to the nearest tone (or tension) of the chord sounding at it;
    /// notes outside every chord follow the scale instead.
    Chord,
    /// Move each note to the nearest octave of the chord's bass (slash bass or root).
    Bass,
    /// Transpose each note by the shortest interval from `reference_root` to the root of
    /// the chord sounding at it, preserving voicing shape.
    Parallel,
}

/// Returns the conformed MIDI key for one note at an absolute timeline tick.
///
/// Notes without applicable harmony (no key and no chord) are returned unchanged.
/// `reference_root` is only used by [`HarmonyFollowMode::Parallel`]; it defaults to the
/// tonic of the key in force, or `0` (C) when no key is set.
pub fn conform_key(
    harmony: &Harmony,
    key: u8,
    tick: i64,
    mode: HarmonyFollowMode,
    reference_root: Option<u8>,
) -> u8 {
    let chord = harmony.chord_at(tick);
    let scale = harmony.key_at(tick);
    match mode {
        HarmonyFollowMode::Scale => match scale {
            Some(scale) => nearest_in_classes(key, &scale.pitch_classes()),
            None => key,
        },
        HarmonyFollowMode::Chord => match (chord, scale) {
            (Some(chord), _) => nearest_in_classes(key, &chord.symbol.pitch_classes()),
            (None, Some(scale)) => nearest_in_classes(key, &scale.pitch_classes()),
            (None, None) => key,
        },
        HarmonyFollowMode::Bass => match chord {
            Some(chord) => nearest_in_classes(key, &[chord.symbol.bass_pitch_class()]),
            None => key,
        },
        HarmonyFollowMode::Parallel => match chord {
            Some(chord) => {
                let reference = reference_root
                    .map(|root| root % 12)
                    .or_else(|| scale.map(|scale| scale.tonic))
                    .unwrap_or(0);
                let mut delta =
                    (i32::from(chord.symbol.root) - i32::from(reference)).rem_euclid(12);
                if delta > 6 {
                    delta -= 12;
                }
                (i32::from(key) + delta).clamp(0, 127) as u8
            }
            None => key,
        },
    }
}

/// Moves `key` to the nearest MIDI key whose pitch class is in `classes`.
///
/// Ties resolve downward so repeated conforming is stable. The result stays in `0..=127`.
pub fn nearest_in_classes(key: u8, classes: &[u8]) -> u8 {
    if classes.is_empty() {
        return key;
    }
    let key = i32::from(key);
    // At MIDI range edges the nearest octave can be up to 11 semitones away.
    for distance in 0..=11 {
        for candidate in [key - distance, key + distance] {
            if (0..=127).contains(&candidate) && classes.contains(&((candidate % 12) as u8)) {
                return candidate as u8;
            }
        }
    }
    key as u8
}

/// Note name of a pitch class with sharp or flat spelling.
pub fn pitch_class_name(pitch_class: u8, prefer_flats: bool) -> &'static str {
    const SHARPS: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    const FLATS: [&str; 12] = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    let index = usize::from(pitch_class % 12);
    if prefer_flats {
        FLATS[index]
    } else {
        SHARPS[index]
    }
}

fn validate_pitch_class(value: u8) -> Result<(), HarmonyError> {
    if value > 11 {
        return Err(HarmonyError::InvalidPitchClass(value));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(value: i64) -> BeatTick {
        BeatTick::new(value).unwrap()
    }

    fn chord(id: u128, start: i64, length: i64, root: u8, quality: ChordQuality) -> ChordEvent {
        ChordEvent {
            id: ChordId::from_uuid(Uuid::from_u128(id)),
            start: tick(start),
            length: tick(length),
            symbol: ChordSymbol::new(root, quality).unwrap(),
        }
    }

    fn key(id: u128, position: i64, tonic: u8, mode: ScaleMode) -> KeySignature {
        KeySignature {
            id: KeySignatureId::from_uuid(Uuid::from_u128(id)),
            position: tick(position),
            tonic,
            mode,
        }
    }

    #[test]
    fn chord_names_follow_lead_sheet_conventions() {
        let mut symbol = ChordSymbol::new(9, ChordQuality::Minor7).unwrap();
        assert_eq!(symbol.name(false), "Am7");
        symbol = ChordSymbol {
            root: 7,
            quality: ChordQuality::Dominant7,
            tensions: vec![Tension::Thirteen, Tension::Flat9],
            bass: None,
        };
        assert_eq!(symbol.name(false), "G7(b9,13)");
        symbol = ChordSymbol {
            root: 0,
            quality: ChordQuality::Major,
            tensions: vec![],
            bass: Some(4),
        };
        assert_eq!(symbol.name(false), "C/E");
        assert_eq!(
            ChordSymbol::new(10, ChordQuality::Major)
                .unwrap()
                .name(true),
            "Bb"
        );
    }

    #[test]
    fn pitch_classes_include_tensions_once() {
        let symbol = ChordSymbol {
            root: 2,
            quality: ChordQuality::Minor7,
            tensions: vec![Tension::Nine, Tension::Eleven],
            bass: Some(0),
        };
        assert_eq!(symbol.pitch_classes(), vec![2, 5, 9, 0, 4, 7]);
        assert_eq!(symbol.bass_pitch_class(), 0);
    }

    #[test]
    fn key_spelling_prefers_flats_for_flat_keys() {
        assert!(!key(1, 0, 0, ScaleMode::Major).prefers_flats());
        assert!(key(1, 0, 5, ScaleMode::Major).prefers_flats());
        // D minor is the relative minor of F major.
        assert!(key(1, 0, 2, ScaleMode::NaturalMinor).prefers_flats());
        // E minor is the relative minor of G major.
        assert!(!key(1, 0, 4, ScaleMode::NaturalMinor).prefers_flats());
    }

    #[test]
    fn validation_rejects_overlap_duplicates_and_bad_pitch_classes() {
        let mut harmony = Harmony {
            key_signatures: vec![],
            chords: vec![
                chord(1, 0, 100, 0, ChordQuality::Major),
                chord(2, 50, 100, 7, ChordQuality::Major),
            ],
        };
        assert!(matches!(
            harmony.validate(),
            Err(HarmonyError::OverlappingChords { .. })
        ));
        harmony.chords[1].start = tick(100);
        assert_eq!(harmony.validate(), Ok(()));
        harmony.chords[1].symbol.root = 12;
        assert_eq!(harmony.validate(), Err(HarmonyError::InvalidPitchClass(12)));
        harmony.chords[1].symbol.root = 7;
        harmony.key_signatures = vec![
            key(1, 0, 0, ScaleMode::Major),
            key(2, 0, 9, ScaleMode::NaturalMinor),
        ];
        assert_eq!(
            harmony.validate(),
            Err(HarmonyError::KeySignaturePositionConflict(0))
        );
        harmony.key_signatures[1].position = tick(10);
        harmony.chords[1].length = BeatTick::ZERO;
        assert!(matches!(
            harmony.validate(),
            Err(HarmonyError::EmptyChord(_))
        ));
    }

    #[test]
    fn lookups_respect_positions() {
        let mut harmony = Harmony {
            key_signatures: vec![
                key(2, 1000, 7, ScaleMode::Major),
                key(1, 100, 0, ScaleMode::Major),
            ],
            chords: vec![
                chord(1, 0, 500, 0, ChordQuality::Major),
                chord(2, 500, 500, 7, ChordQuality::Dominant7),
            ],
        };
        harmony.sort();
        assert_eq!(
            harmony.key_at(0).unwrap().tonic,
            0,
            "first key applies before it"
        );
        assert_eq!(harmony.key_at(999).unwrap().tonic, 0);
        assert_eq!(harmony.key_at(1000).unwrap().tonic, 7);
        assert_eq!(harmony.chord_at(499).unwrap().symbol.root, 0);
        assert_eq!(harmony.chord_at(500).unwrap().symbol.root, 7);
        assert!(harmony.chord_at(1000).is_none());
    }

    #[test]
    fn parallel_follow_is_relative_to_the_key_tonic() {
        // In D major a phrase is written against the tonic D: over the I chord (D) it
        // stays, over the IV chord (G) it moves up a fourth. Without a key, C is the base.
        let in_d = Harmony {
            key_signatures: vec![key(1, 0, 2, ScaleMode::Major)],
            chords: vec![
                chord(1, 0, 1000, 2, ChordQuality::Major),
                chord(2, 1000, 1000, 7, ChordQuality::Major),
            ],
        };
        assert_eq!(
            conform_key(&in_d, 62, 0, HarmonyFollowMode::Parallel, None),
            62
        );
        assert_eq!(
            conform_key(&in_d, 62, 1000, HarmonyFollowMode::Parallel, None),
            67
        );
        // An explicit reference root overrides the key.
        assert_eq!(
            conform_key(&in_d, 60, 0, HarmonyFollowMode::Parallel, Some(0)),
            62
        );
        let no_key = Harmony {
            key_signatures: vec![],
            chords: vec![chord(1, 0, 1000, 2, ChordQuality::Major)],
        };
        assert_eq!(
            conform_key(&no_key, 60, 0, HarmonyFollowMode::Parallel, None),
            62
        );
    }

    #[test]
    fn conform_modes_move_notes_to_expected_keys() {
        let harmony = Harmony {
            key_signatures: vec![key(1, 0, 0, ScaleMode::Major)],
            chords: vec![chord(1, 0, 1000, 9, ChordQuality::Minor)],
        };
        // C#4 (61) in C major: equidistant from C (60) and D (62) -> resolves down.
        assert_eq!(
            conform_key(&harmony, 61, 0, HarmonyFollowMode::Scale, None),
            60
        );
        // F4 (65) over Am: nearest chord tone is E (64).
        assert_eq!(
            conform_key(&harmony, 65, 0, HarmonyFollowMode::Chord, None),
            64
        );
        // D4 (62) over Am: C (60) and E (64) tie -> C.
        assert_eq!(
            conform_key(&harmony, 62, 0, HarmonyFollowMode::Chord, None),
            60
        );
        // Bass: E2 (40) -> nearest A is 45 (A2) vs 33 (A1): 45 is closer.
        assert_eq!(
            conform_key(&harmony, 40, 0, HarmonyFollowMode::Bass, None),
            45
        );
        // Parallel from C (tonic) to Am root: down 3 semitones (shorter than up 9).
        assert_eq!(
            conform_key(&harmony, 64, 0, HarmonyFollowMode::Parallel, None),
            61
        );
        assert_eq!(
            conform_key(&harmony, 64, 0, HarmonyFollowMode::Parallel, Some(9)),
            64
        );
        // Outside the chord: Chord falls back to scale, Bass/Parallel leave the note.
        assert_eq!(
            conform_key(&harmony, 61, 2000, HarmonyFollowMode::Chord, None),
            60
        );
        assert_eq!(
            conform_key(&harmony, 61, 2000, HarmonyFollowMode::Bass, None),
            61
        );
        // No harmony at all: unchanged.
        let empty = Harmony::default();
        assert_eq!(
            conform_key(&empty, 61, 0, HarmonyFollowMode::Scale, None),
            61
        );
    }

    #[test]
    fn conforming_is_idempotent_and_stays_in_midi_range() {
        let harmony = Harmony {
            key_signatures: vec![key(1, 0, 11, ScaleMode::Major)],
            chords: vec![],
        };
        for key in 0..=127u8 {
            let once = conform_key(&harmony, key, 0, HarmonyFollowMode::Scale, None);
            assert!(once <= 127);
            assert_eq!(
                conform_key(&harmony, once, 0, HarmonyFollowMode::Scale, None),
                once
            );
            assert!(harmony.key_signatures[0].contains(once % 12));
        }
        assert_eq!(nearest_in_classes(127, &[0]), 120);
        assert_eq!(nearest_in_classes(0, &[11]), 11);
    }

    #[test]
    fn serde_roundtrip_omits_empty_optional_fields() {
        let harmony = Harmony {
            key_signatures: vec![key(1, 0, 2, ScaleMode::Dorian)],
            chords: vec![chord(1, 0, 960_000, 2, ChordQuality::Minor7)],
        };
        let json = serde_json::to_string(&harmony).unwrap();
        assert!(!json.contains("tensions"));
        assert!(!json.contains("bass"));
        let back: Harmony = serde_json::from_str(&json).unwrap();
        assert_eq!(back, harmony);
        let empty: Harmony = serde_json::from_str("{}").unwrap();
        assert!(empty.is_empty());
    }
}
