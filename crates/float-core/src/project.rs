//! v3 §3.1 Phase 0 project state with copy-on-write structural sharing.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::{Clip, ClipContent, ClipId, ClipModelError, Db, MediaId, TempoMap, TimeModelError};

/// Errors raised while constructing or validating v3 §3.1 project state.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum ProjectError {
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
    /// A time signature was invalid.
    #[error("invalid time signature {numerator}/{denominator}")]
    InvalidTimeSignature {
        /// Beats in one measure.
        numerator: u8,
        /// Beat-note denominator.
        denominator: u8,
    },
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

/// v3 §3.1: project meter used by the Phase 0 timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TimeSignature {
    numerator: u8,
    denominator: u8,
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
        })
    }

    /// Returns the beats per measure.
    pub const fn numerator(self) -> u8 {
        self.numerator
    }

    /// Returns the beat-note denominator.
    pub const fn denominator(self) -> u8 {
        self.denominator
    }
}

/// v3 §3.1: immutable project metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectMeta {
    schema_version: u32,
    project_id: ProjectId,
    sample_rate: u32,
    tempo_map: TempoMap,
    time_signature: TimeSignature,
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
            time_signature,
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
    pub const fn time_signature(&self) -> TimeSignature {
        self.time_signature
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

/// v3 §3.1: empty Phase 0 effect-chain placeholder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EffectInstance {
    id: InstanceId,
}

impl EffectInstance {
    /// Creates a placeholder effect instance.
    pub const fn placeholder(id: InstanceId) -> Self {
        Self { id }
    }

    /// Returns the stable instance identifier.
    pub const fn id(&self) -> InstanceId {
        self.id
    }
}

/// v3 §3.1: empty Phase 0 automation-lane placeholder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutomationLane {
    id: AutomationLaneId,
}

impl AutomationLane {
    /// Creates a placeholder automation lane.
    pub const fn placeholder(id: AutomationLaneId) -> Self {
        Self { id }
    }

    /// Returns the stable lane identifier.
    pub const fn id(&self) -> AutomationLaneId {
        self.id
    }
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

    pub(crate) fn clips_mut(&mut self) -> &mut Vec<Clip> {
        Arc::make_mut(&mut self.clips)
    }

    pub(crate) fn set_volume(&mut self, value: Db) {
        self.volume = value;
    }

    pub(crate) fn set_pan(&mut self, value: Pan) {
        self.pan = value;
    }

    pub(crate) fn set_mute(&mut self, value: bool) {
        self.mute = value;
    }

    pub(crate) fn set_solo(&mut self, value: bool) {
        self.solo = value;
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
        }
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
}

/// v3 §3.1: minimum Phase 0 mixer routing state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MixerState {
    master_track: Option<TrackId>,
}

impl MixerState {
    /// Creates mixer state with an optional master track.
    pub const fn new(master_track: Option<TrackId>) -> Self {
        Self { master_track }
    }

    /// Returns the designated master track.
    pub const fn master_track(&self) -> Option<TrackId> {
        self.master_track
    }

    pub(crate) fn set_master_track(&mut self, value: Option<TrackId>) {
        self.master_track = value;
    }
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
}

impl Project {
    /// Creates and validates an immutable project snapshot.
    pub fn new(
        meta: ProjectMeta,
        tracks: Vec<Track>,
        mixer: MixerState,
        pool: Vec<MediaAsset>,
    ) -> Result<Self, ProjectError> {
        let project = Self {
            meta: Arc::new(meta),
            tracks: Arc::new(tracks),
            mixer: Arc::new(mixer),
            pool: Arc::new(pool),
        };
        project.validate()?;
        Ok(project)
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

    /// Finds one track by stable identifier.
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    /// Finds one media asset by stable identifier.
    pub fn media_asset(&self, id: MediaId) -> Option<&MediaAsset> {
        self.pool.iter().find(|asset| asset.id == id)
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

    /// Re-validates all Phase 0 project invariants.
    pub fn validate(&self) -> Result<(), ProjectError> {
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
            if self.tracks[..index]
                .iter()
                .any(|other| other.id == track.id)
            {
                return Err(ProjectError::DuplicateTrackId(track.id));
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
        if let Some(master) = self.mixer.master_track {
            if self
                .track(master)
                .is_none_or(|track| track.kind != TrackKind::Master)
            {
                return Err(ProjectError::InvalidMixerMaster(master));
            }
        }

        for (index, asset) in self.pool.iter().enumerate() {
            if self.pool[..index].iter().any(|other| other.id == asset.id) {
                return Err(ProjectError::DuplicateMediaId(asset.id));
            }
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
                if let ClipContent::Audio(audio) = &clip.content {
                    if !self.pool.iter().any(|asset| asset.id == audio.media_id) {
                        return Err(ProjectError::MissingMedia {
                            clip: clip.id,
                            media: audio.media_id,
                        });
                    }
                }
                if matches!(&clip.content, ClipContent::Midi(_))
                    && (!matches!(clip.placement, crate::ClipPlacement::Musical { .. })
                        || !matches!(clip.extent, crate::ClipExtent::Musical { .. }))
                {
                    return Err(ProjectError::InvalidMidiTimeDomain(clip.id));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn tracks_mut(&mut self) -> &mut Vec<Track> {
        Arc::make_mut(&mut self.tracks)
    }

    pub(crate) fn mixer_mut(&mut self) -> &mut MixerState {
        Arc::make_mut(&mut self.mixer)
    }

    pub(crate) fn pool_mut(&mut self) -> &mut Vec<MediaAsset> {
        Arc::make_mut(&mut self.pool)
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

pub(crate) fn track_accepts_clip(kind: TrackKind, content: &ClipContent) -> bool {
    matches!(
        (kind, content),
        (TrackKind::Audio, ClipContent::Audio(_)) | (TrackKind::Midi, ClipContent::Midi(_))
    )
}
