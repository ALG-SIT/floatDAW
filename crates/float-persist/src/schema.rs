//! v3 §8.1 stable project JSON envelope and validated reconstruction.

use float_core::{
    AutomationLane, Clip, CreativeIntent, Db, EffectInstance, Harmony, LoopRegion, Marker,
    MediaAsset, MeterMap, MixerState, Pan, Project, ProjectError, ProjectId, ProjectMeta,
    ProjectRevision, SendRoute, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
    TrackOutputGroup,
};
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// v3.3 §6 Phase 0 project schema version.
pub const SCHEMA_VERSION: u32 = 15;
const PRE_BEAT_GROUPS_SCHEMA_VERSION: u32 = 14;
/// Before non-destructive edge edits: `Clip.region_edit` defaults to absent.
const PRE_REGION_EDIT_SCHEMA_VERSION: u32 = 13;
/// Schema before project harmony (key signatures and chord track).
const PRE_HARMONY_SCHEMA_VERSION: u32 = 12;
const PRE_PITCH_BEND_RANGE_SCHEMA_VERSION: u32 = 10;
const PRE_TRACK_GROUP_SCHEMA_VERSION: u32 = 11;
/// Schema before per-event MIDI channels and Program Change.
const PRE_PROGRAM_CHANGE_SCHEMA_VERSION: u32 = 9;
const LEGACY_SCHEMA_VERSION: u32 = 1;
const PRE_FADER_SCHEMA_VERSION: u32 = 2;
const ROUTING_SCHEMA_VERSION: u32 = 3;
const CYCLE_SCHEMA_VERSION: u32 = 4;
const AUTOMATION_SCHEMA_VERSION: u32 = 5;
const MIDI_EXPRESSION_SCHEMA_VERSION: u32 = 6;
/// The last version written before ADR-0090 added plug-in media slots. Projects
/// at this version load unchanged: every instance simply has no slots.
const PRE_PLUGIN_MEDIA_SCHEMA_VERSION: u32 = 8;

/// Single source of truth for loadable schema versions (envelope and manifest).
pub(crate) fn supported_schema(version: u32) -> bool {
    matches!(
        version,
        LEGACY_SCHEMA_VERSION
            | PRE_FADER_SCHEMA_VERSION
            | ROUTING_SCHEMA_VERSION
            | CYCLE_SCHEMA_VERSION
            | AUTOMATION_SCHEMA_VERSION
            | MIDI_EXPRESSION_SCHEMA_VERSION
            | PRE_PLUGIN_MEDIA_SCHEMA_VERSION
            | PRE_PROGRAM_CHANGE_SCHEMA_VERSION
            | PRE_PITCH_BEND_RANGE_SCHEMA_VERSION
            | PRE_TRACK_GROUP_SCHEMA_VERSION
            | PRE_HARMONY_SCHEMA_VERSION
            | PRE_REGION_EDIT_SCHEMA_VERSION
            | PRE_BEAT_GROUPS_SCHEMA_VERSION
            | SCHEMA_VERSION
    )
}

/// Errors raised while encoding or reconstructing the v3 §8.1 project envelope.
#[derive(Debug, Error)]
pub enum SchemaError {
    /// The file uses a schema for which Phase 0 has no migration chain.
    #[error("schema version {found} is not supported; expected {supported}")]
    SchemaMismatch {
        /// Version found in the persisted document.
        found: u32,
        /// Version supported by this build.
        supported: u32,
    },
    /// The application version string was empty.
    #[error("app_version must not be empty")]
    EmptyAppVersion,
    /// JSON encoding or decoding failed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Reconstructed project state violated a core invariant.
    #[error(transparent)]
    Project(#[from] ProjectError),
}

/// v3 §8.1 `project.json` root.
///
/// Arc-backed aggregate state is copied into value vectors here. Arc identity and sharing
/// never appear in the persisted representation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectEnvelope {
    schema_version: u32,
    app_version: String,
    project_id: ProjectId,
    sample_rate: u32,
    tempo_map: TempoMap,
    meter_map: MeterMap,
    tracks: Vec<TrackEnvelope>,
    #[serde(default)]
    track_groups: Vec<TrackOutputGroup>,
    mixer: MixerEnvelope,
    pool: Vec<MediaAsset>,
    #[serde(default)]
    markers: Vec<Marker>,
    #[serde(default)]
    creative_intents: Vec<CreativeIntent>,
    /// Key signatures and chord track; absent before schema 13.
    #[serde(default, skip_serializing_if = "Harmony::is_empty")]
    harmony: Harmony,
    #[serde(default)]
    loop_enabled: bool,
    #[serde(default)]
    loop_start: u64,
    #[serde(default)]
    loop_end: u64,
    project_revision: u64,
    /// Autosave-only proof of which committed manifest this recovery state extends.
    /// Omitted from ordinary project saves and ignored by project state reconstruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_base_manifest_hash: Option<String>,
}

impl ProjectEnvelope {
    /// v3 §8.1: snapshots a core project into the schema-versioned value envelope.
    pub fn from_project(
        project: &Project,
        revision: ProjectRevision,
        app_version: impl Into<String>,
    ) -> Result<Self, SchemaError> {
        Self::from_project_with_recovery_base(project, revision, app_version, None)
    }

    /// Builds an autosave envelope linked to the exact committed manifest it extends.
    pub(crate) fn from_project_with_recovery_base(
        project: &Project,
        revision: ProjectRevision,
        app_version: impl Into<String>,
        recovery_base_manifest_hash: Option<String>,
    ) -> Result<Self, SchemaError> {
        if !supported_schema(project.meta().schema_version()) {
            return Err(SchemaError::SchemaMismatch {
                found: project.meta().schema_version(),
                supported: SCHEMA_VERSION,
            });
        }
        let app_version = app_version.into();
        if app_version.trim().is_empty() {
            return Err(SchemaError::EmptyAppVersion);
        }

        Ok(Self {
            schema_version: SCHEMA_VERSION,
            app_version,
            project_id: project.meta().project_id(),
            sample_rate: project.meta().sample_rate(),
            tempo_map: project.meta().tempo_map().clone(),
            meter_map: project.meta().meter_map().clone(),
            tracks: project.tracks().iter().map(TrackEnvelope::from).collect(),
            track_groups: project.track_groups().to_vec(),
            mixer: MixerEnvelope {
                master_track: project.mixer().master_track(),
                sends: project.mixer().sends().to_vec(),
            },
            pool: project.pool().to_vec(),
            markers: project.markers().to_vec(),
            creative_intents: project.creative_intents().to_vec(),
            harmony: project.harmony().clone(),
            loop_enabled: project.loop_region().enabled(),
            loop_start: project.loop_region().start(),
            loop_end: project.loop_region().end(),
            project_revision: revision.get(),
            recovery_base_manifest_hash,
        })
    }

    /// Returns the schema version stored at the JSON root.
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Returns the application version that wrote the document.
    pub fn app_version(&self) -> &str {
        &self.app_version
    }

    /// Returns the committed project revision stored with this snapshot.
    pub const fn project_revision(&self) -> ProjectRevision {
        ProjectRevision::new(self.project_revision)
    }

    /// v3 §8.1: reconstructs validated core state and fresh Arc ownership.
    pub fn into_loaded(self) -> Result<LoadedProject, SchemaError> {
        if !supported_schema(self.schema_version) {
            return Err(SchemaError::SchemaMismatch {
                found: self.schema_version,
                supported: SCHEMA_VERSION,
            });
        }
        if self.app_version.trim().is_empty() {
            return Err(SchemaError::EmptyAppVersion);
        }

        let meta = ProjectMeta::with_meter_map(
            SCHEMA_VERSION,
            self.project_id,
            self.sample_rate,
            self.tempo_map,
            self.meter_map,
        )?;
        let tracks = self
            .tracks
            .into_iter()
            .map(TrackEnvelope::into_track)
            .collect::<Result<Vec<_>, _>>()?;
        let project = Project::with_project_state(
            meta,
            tracks,
            MixerState::with_sends(self.mixer.master_track, self.mixer.sends),
            self.pool,
            self.markers,
            self.creative_intents,
            LoopRegion::new(self.loop_enabled, self.loop_start, self.loop_end)?,
        )?
        .with_track_groups(self.track_groups)?
        .with_harmony(self.harmony)?;

        Ok(LoadedProject {
            project,
            revision: ProjectRevision::new(self.project_revision),
            app_version: self.app_version,
            recovery_base_manifest_hash: self.recovery_base_manifest_hash,
        })
    }
}

/// v3 §8.1 loaded project snapshot and its persisted metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedProject {
    project: Project,
    revision: ProjectRevision,
    app_version: String,
    recovery_base_manifest_hash: Option<String>,
}

impl LoadedProject {
    /// Returns the reconstructed core project.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Returns the persisted committed revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns the application version that wrote the selected snapshot.
    pub fn app_version(&self) -> &str {
        &self.app_version
    }

    /// Returns the manifest digest attached to an autosave, if present.
    pub(crate) fn recovery_base_manifest_hash(&self) -> Option<&str> {
        self.recovery_base_manifest_hash.as_deref()
    }

    /// Consumes the load result and returns the reconstructed core project.
    pub fn into_project(self) -> Project {
        self.project
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TimeSignatureEnvelope {
    numerator: u8,
    denominator: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct MixerEnvelope {
    master_track: Option<TrackId>,
    #[serde(default)]
    sends: Vec<SendRoute>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TrackEnvelope {
    id: TrackId,
    kind: TrackKind,
    name: String,
    clips: Vec<Clip>,
    chain: Vec<EffectInstance>,
    automation: Vec<AutomationLane>,
    volume: Db,
    pan: Pan,
    mute: bool,
    solo: bool,
    #[serde(default = "default_pitch_bend_range")]
    pitch_bend_range: u8,
}

fn default_pitch_bend_range() -> u8 {
    2
}

impl From<&Track> for TrackEnvelope {
    fn from(track: &Track) -> Self {
        Self {
            id: track.id(),
            kind: track.kind(),
            name: track.name().to_owned(),
            clips: track.clips().to_vec(),
            chain: track.chain().to_vec(),
            automation: track.automation().to_vec(),
            volume: track.volume(),
            pan: track.pan(),
            mute: track.mute(),
            solo: track.solo(),
            pitch_bend_range: track.pitch_bend_range(),
        }
    }
}

impl TrackEnvelope {
    fn into_track(self) -> Result<Track, ProjectError> {
        Track::from_parts(
            self.id,
            self.kind,
            self.name,
            self.clips,
            self.chain,
            self.automation,
            TrackMixState {
                volume: self.volume,
                pan: self.pan,
                mute: self.mute,
                solo: self.solo,
            },
        )
        .with_pitch_bend_range(self.pitch_bend_range)
    }
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema_version: u32,
}

pub(crate) fn encode(envelope: &ProjectEnvelope) -> Result<Vec<u8>, SchemaError> {
    // Production parsing enables serde_json's `float_roundtrip` feature. This preserves
    // the exact f64 bits for BPM, gain, pan, and stretch-rate values found in report 0001.
    let mut bytes = serde_json::to_vec_pretty(envelope)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<LoadedProject, SchemaError> {
    let probe: SchemaProbe = serde_json::from_slice(bytes)?;
    if !supported_schema(probe.schema_version) {
        return Err(SchemaError::SchemaMismatch {
            found: probe.schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    if value.get("tempo_map").is_none() {
        let sample_rate = value
            .get("sample_rate")
            .and_then(serde_json::Value::as_u64)
            .and_then(|rate| u32::try_from(rate).ok())
            .ok_or_else(|| serde_json::Error::custom("legacy project has no valid sample_rate"))?;
        let bpm = value
            .get("tempo_bpm")
            .or_else(|| value.get("tempo"))
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| serde_json::Error::custom("legacy project has no tempo"))?;
        value["tempo_map"] =
            serde_json::to_value(TempoMap::constant(sample_rate, bpm).map_err(|error| {
                serde_json::Error::custom(format!("invalid legacy tempo: {error}"))
            })?)?;
    }
    if value.get("meter_map").is_none() {
        let signature_value = value
            .get("time_signature")
            .cloned()
            .ok_or_else(|| serde_json::Error::custom("legacy project has no time_signature"))?;
        let signature: TimeSignatureEnvelope = serde_json::from_value(signature_value)?;
        let signature = TimeSignature::new(signature.numerator, signature.denominator)
            .map_err(serde_json::Error::custom)?;
        value["meter_map"] = serde_json::to_value(
            MeterMap::constant(signature).map_err(serde_json::Error::custom)?,
        )?;
    }
    migrate_legacy_clap_stand_ins(&mut value);
    serde_json::from_value::<ProjectEnvelope>(value)?.into_loaded()
}

/// ADR-0140: rewrites the retired `clap:float.eq` / `clap:float.comp` ids.
///
/// Older catalogs advertised Float's built-in EQ and compressor under a CLAP
/// label. The engine never hosted those ids, so such slots played as
/// passthrough. They now load as the built-in processors they named. The walk
/// covers every backend-qualified id in the document (chain slots and
/// automation targets alike), so a lane keeps matching its slot. The real
/// self-CLAP test ids (`dev.floatdaw.self-*`) are left untouched.
fn migrate_legacy_clap_stand_ins(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            let is_stand_in = map.get("backend").and_then(serde_json::Value::as_str)
                == Some("clap")
                && matches!(
                    map.get("id").and_then(serde_json::Value::as_str),
                    Some("float.eq" | "float.comp")
                );
            if is_stand_in {
                map.insert("backend".to_owned(), "built_in".into());
                return;
            }
            map.values_mut().for_each(migrate_legacy_clap_stand_ins);
        }
        serde_json::Value::Array(items) => {
            items.iter_mut().for_each(migrate_legacy_clap_stand_ins);
        }
        _ => {}
    }
}
