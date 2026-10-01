//! Factory starting points and user-owned, self-contained project templates.

use std::fs;
use std::path::{Path, PathBuf};

use float_core::{
    Actor, AddClip, AddMediaAsset, AddTrack, ApplyContext, Batch, BeatTick, ClipContent,
    ClipExtent, ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, InsertEffect,
    InstanceId, MediaId, MidiClipContent, MixerState, Note, Pan, PermissionLevel, Project,
    ProjectId, ProjectMeta, SetEffectParam, SetPluginMedia, SetTrackParam, TICKS_PER_QUARTER,
    TempoMap, TimeSignature, Timestamp, TrackId, TrackKind, TrackParam,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

/// What a starting point contains.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectTemplateKind {
    /// Empty or preconfigured tracks without music.
    Template,
    /// A playable demonstration using built-in instruments.
    Sample,
}

/// One starting point shown in the project home.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectTemplateEntry {
    /// Stable opaque identifier; never an arbitrary source path.
    pub id: String,
    /// Display name; factory entries also have a localization key.
    pub name: String,
    /// Short explanation of the starting point.
    pub description: String,
    /// Translation key suffix for factory entries, absent for user names.
    pub factory_key: Option<String>,
    /// Whether this is a template or playable sample.
    pub kind: ProjectTemplateKind,
    /// Whether the entry was saved by this user.
    pub user_created: bool,
    /// Backend-qualified plugins needed to reproduce the saved state.
    pub required_plugins: Vec<String>,
}

/// Errors exposed by the project template service without internal paths.
#[derive(Debug, Error)]
pub enum ProjectTemplateError {
    /// Unknown or malformed entry identifier.
    #[error("this template is no longer available; refresh the list")]
    NotFound,
    /// A user template needs a useful name and bounded text.
    #[error("enter a name of 1–120 characters and a description of at most 2000 characters")]
    InvalidName,
    /// A saved template requires project recovery before use.
    #[error("this template could not be read; save a new copy from its original project")]
    InvalidProject,
    /// A filesystem or metadata operation failed.
    #[error("could not read or write the template library")]
    Library,
    /// A self-contained project copy failed.
    #[error(transparent)]
    Copy(#[from] float_persist::TemplateCopyError),
}

const FACTORY: &[(&str, &str, &str, ProjectTemplateKind)] = &[
    (
        "empty",
        "Empty project",
        "Start with an empty timeline.",
        ProjectTemplateKind::Template,
    ),
    (
        "recording",
        "Recording",
        "Two audio tracks ready for your inputs.",
        ProjectTemplateKind::Template,
    ),
    (
        "beat",
        "Beat production",
        "A bass and lead instrument ready for MIDI.",
        ProjectTemplateKind::Template,
    ),
    (
        "mixing",
        "Mixing",
        "Four audio tracks with built-in EQ.",
        ProjectTemplateKind::Template,
    ),
    (
        "pulse",
        "Prism Afterglow",
        "A 32-bar synthwave song with eight sections, sampled plucks and evolving harmony.",
        ProjectTemplateKind::Sample,
    ),
    (
        "keys",
        "Paper Constellations",
        "A 32-bar downtempo song with sampled keys, syncopated drums and a lyrical lead.",
        ProjectTemplateKind::Sample,
    ),
    (
        "layers",
        "Tidal Circuit",
        "A 32-bar broken-beat song with sampled mallets, shifting chords and a full effects mix.",
        ProjectTemplateKind::Sample,
    ),
];

/// Lists factory entries followed by valid user templates in stable name order.
pub fn list_project_templates(
    config_dir: &Path,
) -> Result<Vec<ProjectTemplateEntry>, ProjectTemplateError> {
    let mut result: Vec<_> = FACTORY
        .iter()
        .map(|(id, name, description, kind)| ProjectTemplateEntry {
            id: format!("factory:{id}"),
            name: (*name).into(),
            description: (*description).into(),
            factory_key: Some((*id).into()),
            kind: *kind,
            user_created: false,
            required_plugins: match *id {
                "empty" | "recording" => vec![],
                "mixing" => vec!["builtin:float.eq".into()],
                "pulse" | "keys" | "layers" => vec![
                    "builtin:float.synth".into(),
                    "builtin:float.drums".into(),
                    "builtin:float.sampler".into(),
                    "builtin:float.eq".into(),
                    "builtin:float.comp".into(),
                    "builtin:float.reverb".into(),
                    "builtin:float.delay".into(),
                ],
                _ => vec!["builtin:float.synth".into()],
            },
        })
        .collect();
    let directory = config_dir.join("templates");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
        Err(_) => return Err(ProjectTemplateError::Library),
    };
    let mut user = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if Uuid::parse_str(&name).is_err() {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path().join("template.json")) else {
                continue;
            };
            let Ok(mut metadata) = serde_json::from_slice::<ProjectTemplateEntry>(&bytes) else {
                continue;
            };
            metadata.id = format!("user:{name}");
            metadata.factory_key = None;
            metadata.user_created = true;
            user.push(metadata);
        }
    }
    user.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    result.extend(user);
    Ok(result)
}

/// Saves a committed snapshot as a new library item without overwriting an entry.
pub fn save_project_template(
    config_dir: &Path,
    source_dir: &Path,
    snapshot: &Project,
    name: &str,
    description: &str,
    app_version: &str,
) -> Result<ProjectTemplateEntry, ProjectTemplateError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 120
        || name.chars().any(char::is_control)
        || description.chars().count() > 2000
    {
        return Err(ProjectTemplateError::InvalidName);
    }
    let id = Uuid::new_v4();
    let root = config_dir.join("templates");
    fs::create_dir_all(&root).map_err(|_| ProjectTemplateError::Library)?;
    let destination = root.join(id.to_string());
    float_persist::copy_project_snapshot(source_dir, snapshot, &destination, app_version)?;
    let mut required_plugins: Vec<_> = snapshot
        .tracks()
        .iter()
        .flat_map(|t| t.chain())
        .map(|effect| {
            let prefix = match effect.plugin_id().backend {
                float_core::PluginBackendKind::BuiltIn => "builtin",
                float_core::PluginBackendKind::Clap => "clap",
                float_core::PluginBackendKind::Vst3 => "vst3",
                float_core::PluginBackendKind::Au => "au",
            };
            format!("{prefix}:{}", effect.plugin_id().id)
        })
        .collect();
    required_plugins.sort();
    required_plugins.dedup();
    let metadata = ProjectTemplateEntry {
        id: format!("user:{id}"),
        name: name.into(),
        description: description.into(),
        factory_key: None,
        kind: ProjectTemplateKind::Template,
        user_created: true,
        required_plugins,
    };
    let written = serde_json::to_vec_pretty(&metadata)
        .map_err(|_| ProjectTemplateError::Library)
        .and_then(|bytes| {
            fs::write(destination.join("template.json"), bytes)
                .map_err(|_| ProjectTemplateError::Library)
        });
    if let Err(error) = written {
        let _ = fs::remove_dir_all(destination);
        return Err(error);
    }
    Ok(metadata)
}

/// Instantiates a known library entry into an exclusively new project directory.
pub fn create_project_from_template(
    config_dir: &Path,
    id: &str,
    destination: &Path,
    app_version: &str,
) -> Result<Project, ProjectTemplateError> {
    if let Some(factory) = id.strip_prefix("factory:") {
        if !FACTORY.iter().any(|entry| entry.0 == factory) {
            return Err(ProjectTemplateError::NotFound);
        }
        let source = tempfile::tempdir().map_err(|_| ProjectTemplateError::Library)?;
        let project = build_factory(factory, source.path())
            .map_err(|_| ProjectTemplateError::InvalidProject)?;
        return Ok(float_persist::copy_project_snapshot(
            source.path(),
            &project,
            destination,
            app_version,
        )?);
    }
    let source = user_template_path(config_dir, id)?;
    let outcome = float_persist::load_project(&source);
    if !matches!(outcome.decision(), float_persist::LoadDecision::UseCurrent) {
        return Err(ProjectTemplateError::InvalidProject);
    }
    let loaded = outcome
        .into_loaded()
        .ok_or(ProjectTemplateError::InvalidProject)?;
    Ok(float_persist::copy_project_snapshot(
        &source,
        loaded.project(),
        destination,
        app_version,
    )?)
}

fn user_template_path(config: &Path, id: &str) -> Result<PathBuf, ProjectTemplateError> {
    let uuid = id
        .strip_prefix("user:")
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or(ProjectTemplateError::NotFound)?;
    let path = config.join("templates").join(uuid.to_string());
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Err(ProjectTemplateError::NotFound);
    }
    Ok(path)
}

#[cfg(test)]
fn factory_project(id: &str) -> Result<Project, ProjectTemplateError> {
    if !FACTORY.iter().any(|entry| entry.0 == id) {
        return Err(ProjectTemplateError::NotFound);
    }
    let source = tempfile::tempdir().map_err(|_| ProjectTemplateError::Library)?;
    build_factory(id, source.path()).map_err(|_| ProjectTemplateError::InvalidProject)
}

fn build_factory(id: &str, project_dir: &Path) -> Result<Project, Box<dyn std::error::Error>> {
    let rate = 48_000;
    let tempo = match id {
        "pulse" => 112.0,
        "keys" => 92.0,
        "layers" => 126.0,
        _ => 120.0,
    };
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        rate,
        TempoMap::constant(rate, tempo)?,
        TimeSignature::new(4, 4)?,
    )?;
    let mut bus = CommandBus::new(Project::new(meta, vec![], MixerState::default(), vec![])?);
    if matches!(id, "pulse" | "keys" | "layers") {
        add_demo_song(&mut bus, project_dir, DemoSong::from_id(id)?)?;
        return Ok(bus.project().clone());
    }
    let names: &[&str] = match id {
        "empty" => &[],
        "recording" => &["Voice", "Instrument"],
        "mixing" => &["Drums", "Bass", "Music", "Voice"],
        "beat" => &["Bass", "Pulse"],
        _ => &["Bass", "Harmony", "Melody"],
    };
    let audio = matches!(id, "recording" | "mixing");
    let sample = false;
    let mut commands = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let track = TrackId::from_uuid(Uuid::new_v4());
        let instance = InstanceId::from_uuid(Uuid::new_v4());
        commands.push(Command::AddTrack(AddTrack {
            id: track,
            kind: if audio {
                TrackKind::Audio
            } else {
                TrackKind::Midi
            },
            name: (*name).into(),
        }));
        if id != "recording" {
            commands.push(Command::InsertEffect(InsertEffect {
                track,
                instance,
                plugin_id: if audio {
                    "builtin:float.eq"
                } else {
                    "builtin:float.synth"
                }
                .into(),
                at: 0,
            }));
        }
        if !audio {
            commands.push(Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: "gain_db".into(),
                value: -18.0,
            }));
            for (param_id, value) in [
                ("waveform", if index == 0 { 0.0 } else { 1.0 }),
                ("release_ms", if id == "keys" { 800.0 } else { 120.0 }),
            ] {
                commands.push(Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: param_id.into(),
                    value,
                }));
            }
        }
        if id == "layers" && index > 0 {
            commands.push(Command::InsertEffect(InsertEffect {
                track,
                instance: InstanceId::from_uuid(Uuid::new_v4()),
                plugin_id: if index == 1 {
                    "builtin:float.reverb"
                } else {
                    "builtin:float.delay"
                }
                .into(),
                at: 1,
            }));
        }
        if sample {
            let notes = (0..32)
                .map(|step| Note {
                    start: BeatTick::new(step * TICKS_PER_QUARTER).expect("bounded fixture time"),
                    len: BeatTick::new(TICKS_PER_QUARTER * if id == "keys" { 3 } else { 1 } / 4)
                        .expect("bounded fixture duration"),
                    key: (if id == "keys" {
                        60
                    } else {
                        [36, 48, 60][index.min(2)]
                    }) + [0, 3, 7, 10][step as usize % 4],
                    velocity: 78,
                    channel: 0,
                })
                .collect();
            let length = BeatTick::new(32 * TICKS_PER_QUARTER)?;
            commands.push(Command::AddClip(AddClip {
                track,
                clip: ClipId::from_uuid(Uuid::new_v4()),
                placement: ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                extent: ClipExtent::Musical { len: length },
                content: ClipContent::Midi(MidiClipContent {
                    notes,
                    events: vec![],
                    local_start: BeatTick::ZERO,
                    local_len: length,
                }),
            }));
        }
    }
    if !commands.is_empty() {
        bus.apply_batch(
            Batch::new("Create factory starting point", commands),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(0),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 128),
            ),
        )?;
    }
    Ok(bus.project().clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    root: u8,
    tones: [i8; 4],
}

#[derive(Clone, Copy)]
struct DemoSong {
    id: &'static str,
    title: &'static str,
    sample_shape: u8,
    scale_root: u8,
    scale: [i8; 7],
    lead_center: u8,
    progression: &'static [[Chord; 4]; 8],
}

macro_rules! sample_zone {
    ($file:literal, $root:expr, $tune:expr) => {
        SampleZone {
            file_name: $file,
            bytes: include_bytes!(concat!(
                "../../../apps/desktop/src-tauri/factory/instruments/",
                $file
            )),
            root_note: $root,
            tune: $tune,
        }
    };
}

#[derive(Clone, Copy)]
struct SampleZone {
    file_name: &'static str,
    bytes: &'static [u8],
    root_note: f64,
    tune: f64,
}

struct SampleInstrument {
    name: &'static str,
    zones: &'static [SampleZone],
    sustained: bool,
}

struct DemoPalette {
    harmony: &'static SampleInstrument,
    motif: &'static SampleInstrument,
    lead: &'static SampleInstrument,
}

const ELECTRIC_BASS: SampleInstrument = SampleInstrument {
    name: "Electric Bass",
    zones: &[
        sample_zone!("bass_low.flac", 28.0, -0.02),
        sample_zone!("bass_mid.flac", 33.0, -0.03),
        sample_zone!("bass_high.flac", 38.0, 0.04),
    ],
    sustained: false,
};
const PIANO: SampleInstrument = SampleInstrument {
    name: "Piano",
    zones: &[
        sample_zone!("piano_low.flac", 42.0, 0.15),
        sample_zone!("piano_mid.flac", 66.0, 0.01),
        sample_zone!("piano_high.flac", 90.0, 0.07),
    ],
    sustained: false,
};
const NYLON_GUITAR: SampleInstrument = SampleInstrument {
    name: "Nylon Guitar",
    zones: &[
        sample_zone!("nylon_low.flac", 40.0, 0.01),
        sample_zone!("nylon_mid.flac", 52.0, -0.04),
        sample_zone!("nylon_high.flac", 64.0, 0.0),
    ],
    sustained: false,
};
const ELECTRIC_GUITAR: SampleInstrument = SampleInstrument {
    name: "Electric Guitar",
    zones: &[
        sample_zone!("eguitar_low.flac", 45.0, -0.02),
        sample_zone!("eguitar_mid.flac", 52.0, -0.01),
        sample_zone!("eguitar_high.flac", 67.0, 0.02),
    ],
    sustained: false,
};
const HARP: SampleInstrument = SampleInstrument {
    name: "Harp",
    zones: &[
        sample_zone!("harp_low.flac", 38.0, 0.02),
        sample_zone!("harp_mid.flac", 62.0, 0.13),
        sample_zone!("harp_high.flac", 86.0, 0.08),
    ],
    sustained: false,
};
const CLARINET: SampleInstrument = SampleInstrument {
    name: "Clarinet",
    zones: &[
        sample_zone!("clarinet_low.flac", 50.0, -0.06),
        sample_zone!("clarinet_mid.flac", 62.0, -0.19),
        sample_zone!("clarinet_high.flac", 74.0, -0.10),
    ],
    sustained: true,
};
const XYLOPHONE: SampleInstrument = SampleInstrument {
    name: "Xylophone",
    zones: &[
        sample_zone!("xylophone_low.flac", 72.0, -0.14),
        sample_zone!("xylophone_mid.flac", 84.0, -0.14),
        sample_zone!("xylophone_high.flac", 96.0, -0.16),
    ],
    sustained: false,
};

impl DemoSong {
    fn from_id(id: &str) -> Result<Self, ProjectTemplateError> {
        match id {
            "pulse" => Ok(Self {
                id: "pulse",
                title: "Prism Afterglow",
                sample_shape: 0,
                scale_root: 4,
                scale: NATURAL_MINOR,
                lead_center: 78,
                progression: &PRISM_CHORDS,
            }),
            "keys" => Ok(Self {
                id: "keys",
                title: "Paper Constellations",
                sample_shape: 1,
                scale_root: 2,
                scale: MAJOR_SCALE,
                lead_center: 78,
                progression: &PAPER_CHORDS,
            }),
            "layers" => Ok(Self {
                id: "layers",
                title: "Tidal Circuit",
                sample_shape: 2,
                scale_root: 6,
                scale: NATURAL_MINOR,
                lead_center: 78,
                progression: &TIDAL_CHORDS,
            }),
            _ => Err(ProjectTemplateError::NotFound),
        }
    }

    fn palette(self) -> DemoPalette {
        match self.id {
            "pulse" => DemoPalette {
                harmony: &ELECTRIC_GUITAR,
                motif: &PIANO,
                lead: &CLARINET,
            },
            "keys" => DemoPalette {
                harmony: &PIANO,
                motif: &HARP,
                lead: &NYLON_GUITAR,
            },
            _ => DemoPalette {
                harmony: &HARP,
                motif: &XYLOPHONE,
                lead: &CLARINET,
            },
        }
    }
}

const MIN7: [i8; 4] = [0, 3, 7, 10];
const MAJ7: [i8; 4] = [0, 4, 7, 11];
const DOM7: [i8; 4] = [0, 4, 7, 10];
const SUS2: [i8; 4] = [0, 2, 7, 9];
const MAJOR_SCALE: [i8; 7] = [0, 2, 4, 5, 7, 9, 11];
const NATURAL_MINOR: [i8; 7] = [0, 2, 3, 5, 7, 8, 10];

const fn chord(root: u8, tones: [i8; 4]) -> Chord {
    Chord { root, tones }
}

const PRISM_A: [Chord; 4] = [
    chord(52, MIN7),
    chord(48, MAJ7),
    chord(55, MAJ7),
    chord(50, SUS2),
];
const PRISM_B: [Chord; 4] = [
    chord(48, MAJ7),
    chord(50, DOM7),
    chord(52, MIN7),
    chord(55, MAJ7),
];
const PRISM_BRIDGE: [Chord; 4] = [
    chord(45, MIN7),
    chord(48, MAJ7),
    chord(52, MIN7),
    chord(50, SUS2),
];
const PRISM_OUTRO: [Chord; 4] = [
    chord(52, MIN7),
    chord(48, MAJ7),
    chord(50, DOM7),
    chord(52, [0, 3, 7, 12]),
];
// Intro–A–B–B′–bridge–A′–B″–outro. Repeated sections retain the same
// harmonic frame; density, fills, orchestration, and the final cadence vary.
const PRISM_CHORDS: [[Chord; 4]; 8] = [
    PRISM_A,
    PRISM_A,
    PRISM_B,
    PRISM_B,
    PRISM_BRIDGE,
    PRISM_A,
    PRISM_B,
    PRISM_OUTRO,
];

const PAPER_A: [Chord; 4] = [
    chord(50, MAJ7),
    chord(57, DOM7),
    chord(47, MIN7),
    chord(55, MAJ7),
];
const PAPER_B: [Chord; 4] = [
    chord(47, MIN7),
    chord(52, MIN7),
    chord(55, MAJ7),
    chord(57, DOM7),
];
const PAPER_BRIDGE: [Chord; 4] = [
    chord(59, MIN7),
    chord(52, MIN7),
    chord(57, DOM7),
    chord(54, MIN7),
];
const PAPER_OUTRO: [Chord; 4] = [
    chord(50, MAJ7),
    chord(57, DOM7),
    chord(55, MAJ7),
    chord(50, [0, 4, 7, 12]),
];
const PAPER_CHORDS: [[Chord; 4]; 8] = [
    PAPER_A,
    PAPER_A,
    PAPER_B,
    PAPER_B,
    PAPER_BRIDGE,
    PAPER_A,
    PAPER_B,
    PAPER_OUTRO,
];

const TIDAL_A: [Chord; 4] = [
    chord(54, MIN7),
    chord(50, MAJ7),
    chord(45, MAJ7),
    chord(52, DOM7),
];
const TIDAL_B: [Chord; 4] = [
    chord(45, MAJ7),
    chord(52, DOM7),
    chord(54, MIN7),
    chord(50, MAJ7),
];
const TIDAL_BRIDGE: [Chord; 4] = [
    chord(47, MIN7),
    chord(50, MAJ7),
    chord(57, MAJ7),
    chord(49, DOM7),
];
const TIDAL_OUTRO: [Chord; 4] = [
    chord(54, MIN7),
    chord(45, MAJ7),
    chord(49, DOM7),
    chord(54, [0, 3, 7, 12]),
];
const TIDAL_CHORDS: [[Chord; 4]; 8] = [
    TIDAL_A,
    TIDAL_A,
    TIDAL_B,
    TIDAL_B,
    TIDAL_BRIDGE,
    TIDAL_A,
    TIDAL_B,
    TIDAL_OUTRO,
];

fn add_demo_song(
    bus: &mut CommandBus,
    project_dir: &Path,
    song: DemoSong,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut commands = Vec::new();
    let palette = song.palette();
    let add_track = |commands: &mut Vec<Command>,
                     name: &str,
                     instrument: &str,
                     instrument_params: &[(&str, f64)],
                     effects: &[(&str, &[(&str, f64)])]| {
        let track = TrackId::from_uuid(Uuid::new_v4());
        let instance = InstanceId::from_uuid(Uuid::new_v4());
        commands.push(Command::AddTrack(AddTrack {
            id: track,
            kind: TrackKind::Midi,
            name: name.into(),
        }));
        commands.push(Command::InsertEffect(InsertEffect {
            track,
            instance,
            plugin_id: format!("builtin:{instrument}"),
            at: 0,
        }));
        for (param_id, value) in instrument_params {
            commands.push(Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: (*param_id).into(),
                value: *value,
            }));
        }
        for (index, (effect, params)) in effects.iter().enumerate() {
            let effect_instance = InstanceId::from_uuid(Uuid::new_v4());
            commands.push(Command::InsertEffect(InsertEffect {
                track,
                instance: effect_instance,
                plugin_id: format!("builtin:{effect}"),
                at: index + 1,
            }));
            for (param_id, value) in *params {
                commands.push(Command::SetEffectParam(SetEffectParam {
                    instance: effect_instance,
                    param_id: (*param_id).into(),
                    value: *value,
                }));
            }
        }
        (track, instance)
    };
    let add_clip = |commands: &mut Vec<Command>,
                    track: TrackId,
                    start_quarters: i64,
                    quarters: i64,
                    notes: Vec<Note>| {
        let len = BeatTick::new(quarters * TICKS_PER_QUARTER).expect("bounded sample length");
        commands.push(Command::AddClip(AddClip {
            track,
            clip: ClipId::from_uuid(Uuid::new_v4()),
            placement: ClipPlacement::Musical {
                start: BeatTick::new(start_quarters * TICKS_PER_QUARTER).expect("bounded start"),
            },
            extent: ClipExtent::Musical { len },
            content: ClipContent::Midi(MidiClipContent {
                notes,
                events: vec![],
                local_start: BeatTick::ZERO,
                local_len: len,
            }),
        }));
    };
    let note = |start_sixteenths: i64, len_sixteenths: i64, key: u8, velocity: u8| Note {
        start: BeatTick::new(start_sixteenths * TICKS_PER_QUARTER / 4).expect("bounded note"),
        len: BeatTick::new(len_sixteenths * TICKS_PER_QUARTER / 4).expect("bounded note"),
        key,
        velocity,
        channel: 0,
    };

    let (drums, _) = add_track(
        &mut commands,
        "Drums",
        "float.drums",
        &[("gain_db", -11.0)],
        &[("float.comp", &[("threshold_db", -20.0), ("ratio", 3.5)])],
    );
    let bass_name = format!("Bass ({})", ELECTRIC_BASS.name);
    let (bass, bass_instance) = add_track(
        &mut commands,
        &bass_name,
        "float.sampler",
        &[
            ("gain_db", -11.0),
            ("attack_ms", 0.5),
            ("decay_ms", 240.0),
            ("sustain", 1.0),
            ("release_ms", 100.0),
            ("filter_cutoff_hz", 1_600.0),
            ("velocity_sensitivity", 0.85),
        ],
        &[("float.eq", &[("low_gain_db", 2.5), ("high_gain_db", -3.0)])],
    );
    let harmony_name = format!("Harmony ({})", palette.harmony.name);
    let (harmony, harmony_instance) = add_track(
        &mut commands,
        &harmony_name,
        "float.sampler",
        &[
            ("gain_db", -18.0),
            ("attack_ms", 0.5),
            ("decay_ms", 360.0),
            ("sustain", 1.0),
            ("release_ms", 140.0),
            ("filter_cutoff_hz", 6_000.0),
            ("velocity_sensitivity", 0.82),
        ],
        &[(
            "float.reverb",
            &[("room_size", 0.72), ("damping", 0.42), ("mix", 0.24)],
        )],
    );
    let motif_name = format!("Motif ({})", palette.motif.name);
    let (sampler, sampler_instance) = add_track(
        &mut commands,
        &motif_name,
        "float.sampler",
        &[
            ("gain_db", -17.0),
            ("attack_ms", 0.5),
            ("decay_ms", 320.0),
            ("sustain", 1.0),
            ("release_ms", 130.0),
            ("filter_cutoff_hz", 7_000.0),
            ("velocity_sensitivity", 0.85),
        ],
        &[(
            "float.reverb",
            &[("predelay_ms", 28.0), ("room_size", 0.58), ("mix", 0.2)],
        )],
    );
    let lead_name = format!("Lead ({})", palette.lead.name);
    let (lead, lead_instance) = add_track(
        &mut commands,
        &lead_name,
        "float.sampler",
        &[
            ("gain_db", -10.0),
            ("attack_ms", if palette.lead.sustained { 8.0 } else { 0.5 }),
            ("decay_ms", 300.0),
            ("sustain", 1.0),
            (
                "release_ms",
                if palette.lead.sustained { 250.0 } else { 150.0 },
            ),
            ("filter_cutoff_hz", 9_000.0),
            (
                "velocity_sensitivity",
                if palette.lead.sustained { 0.5 } else { 0.85 },
            ),
        ],
        &[(
            "float.delay",
            &[
                ("sync", 1.0),
                ("division", 5.0),
                ("feedback", 0.16),
                ("mix", 0.10),
            ],
        )],
    );
    let (atmosphere, _) = add_track(
        &mut commands,
        "Atmosphere",
        "float.synth",
        &[
            ("waveform", 0.0),
            ("gain_db", -31.0),
            ("attack_ms", 700.0),
            ("decay_ms", 1_200.0),
            ("sustain", 0.72),
            ("release_ms", 320.0),
            ("filter_cutoff_hz", 2_100.0),
        ],
        &[(
            "float.reverb",
            &[("room_size", 0.9), ("damping", 0.55), ("mix", 0.38)],
        )],
    );

    for (track, pan) in [(harmony, -0.18), (sampler, 0.22), (atmosphere, -0.08)] {
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Pan(Pan::new(pan)?),
        }));
    }
    let mut previous_voicing = [52, 55, 59, 62];
    let mut previous_motif = 64;
    for (section, progression) in song.progression.iter().enumerate() {
        let start = section as i64 * 16;
        let intro = section == 0;
        let breakdown = section == 4;
        let outro = section == 7;
        let mut drum_notes = Vec::new();
        let mut bass_notes = Vec::new();
        let mut harmony_notes = Vec::new();
        let mut sampler_notes = Vec::new();
        let mut lead_notes = Vec::new();
        let mut atmosphere_notes = Vec::new();
        for (bar, harmony) in progression.iter().enumerate() {
            let bar16 = (bar as i64) * 16;
            drum_bar(&mut drum_notes, bar16, song.id, section, bar, &note);
            bass_bar(&mut bass_notes, bar16, harmony.root, section, bar, &note);
            let voicing = harmony_voicing(*harmony, previous_voicing);
            previous_voicing = voicing;
            for (voice, pitch) in voicing.iter().enumerate() {
                harmony_notes.push(note(
                    bar16,
                    if outro && bar == 3 { 16 } else { 13 },
                    *pitch,
                    62 + voice as u8 * 3,
                ));
            }
            sampler_bar(
                &mut sampler_notes,
                bar16,
                harmony,
                section,
                song.sample_shape,
                &mut previous_motif,
                &note,
            );
            if intro || breakdown || outro {
                atmosphere_notes.push(note(bar16, 12, harmony.root + 12, 44));
            }
        }
        lead_section(&mut lead_notes, progression, section, song, &note);
        add_clip(&mut commands, drums, start, 16, drum_notes);
        add_clip(&mut commands, bass, start, 16, bass_notes);
        add_clip(&mut commands, harmony, start, 16, harmony_notes);
        add_clip(&mut commands, sampler, start, 16, sampler_notes);
        if !lead_notes.is_empty() {
            voice_lead_phrase(&mut lead_notes, progression, song.lead_center);
            add_clip(&mut commands, lead, start, 16, lead_notes);
        }
        if !atmosphere_notes.is_empty() {
            add_clip(&mut commands, atmosphere, start, 16, atmosphere_notes);
        }
    }
    bus.apply_batch(
        Batch::new(format!("Create {} demo arrangement", song.title), commands),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(0),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1024),
        ),
    )?;
    load_sample_instrument(bus, project_dir, bass_instance, &ELECTRIC_BASS, "bass")?;
    load_sample_instrument(
        bus,
        project_dir,
        harmony_instance,
        palette.harmony,
        "harmony",
    )?;
    load_sample_instrument(bus, project_dir, sampler_instance, palette.motif, "motif")?;
    load_sample_instrument(bus, project_dir, lead_instance, palette.lead, "lead")?;
    Ok(())
}

fn drum_bar<F: Fn(i64, i64, u8, u8) -> Note>(
    notes: &mut Vec<Note>,
    at: i64,
    song: &str,
    section: usize,
    bar: usize,
    note: &F,
) {
    let intro = section == 0;
    let breakdown = section == 4;
    let chorus = matches!(section, 2 | 3 | 6);
    let finale = section == 6;
    let outro = section == 7;
    if outro && bar == 3 {
        notes.push(note(at, 1, 36, 96));
        return;
    }
    let fill = bar == 3 && !breakdown && !outro;
    let fill_start = if matches!(section, 3 | 6) { 8 } else { 12 };
    let kicks: &[i64] = if breakdown {
        &[0]
    } else if song == "keys" {
        &[0, 7, 10]
    } else if song == "layers" {
        &[0, 3, 10, 14]
    } else {
        &[0, 4, 8, 12]
    };
    let active = !intro || bar >= 2;
    if active {
        for step in kicks {
            if (fill && *step >= fill_start) || (outro && bar > 0 && *step > 8) {
                continue;
            }
            notes.push(note(at + step, 1, 36, if *step == 0 { 110 } else { 91 }));
        }
        if !breakdown {
            for step in [4, 12] {
                if fill && step >= fill_start {
                    continue;
                }
                notes.push(note(at + step, 1, 38, if chorus { 103 } else { 92 }));
                if chorus {
                    notes.push(note(at + step, 1, 39, 62));
                }
            }
            // Quiet pickups belong to the broken/downtempo grooves, not every beat.
            if song != "pulse" && !outro {
                notes.push(note(at + 3, 1, 38, 35));
                if !fill {
                    notes.push(note(at + 11, 1, 38, 42));
                }
            }
        }
    }
    if !breakdown {
        let spacing = if intro && bar < 2 || outro { 4 } else { 2 };
        for step in (0..16).step_by(spacing) {
            if fill && step >= fill_start {
                continue;
            }
            let open = chorus && step == 14;
            notes.push(note(
                at + step,
                1,
                if open { 46 } else { 42 },
                if step % 4 == 0 { 70 } else { 48 },
            ));
        }
        if finale && !fill {
            for step in [7, 15] {
                notes.push(note(at + step, 1, 42, 38));
            }
        }
    }
    if fill {
        // Use only the eight pads actually supported by Float Drums. Alternate
        // snare pickups and descending toms, reserving the next downbeat.
        let pattern: &[(i64, u8, u8)] = match song {
            "keys" => &[(12, 38, 65), (14, 45, 76), (15, 41, 88)],
            "layers" => &[(12, 48, 76), (13, 38, 54), (14, 45, 85), (15, 41, 98)],
            _ => &[(12, 38, 78), (13, 48, 84), (14, 45, 90), (15, 41, 100)],
        };
        if fill_start == 8 {
            for (step, velocity) in [(8, 58), (10, 68), (11, 78)] {
                notes.push(note(at + step, 1, 38, velocity));
            }
        }
        for (step, key, velocity) in pattern {
            notes.push(note(at + step, 1, *key, *velocity));
        }
    }
    notes.sort_by_key(|n| (n.start, n.key));
}

fn bass_bar<F: Fn(i64, i64, u8, u8) -> Note>(
    notes: &mut Vec<Note>,
    at: i64,
    root: u8,
    section: usize,
    bar: usize,
    note: &F,
) {
    let pattern: &[(i64, i64, i8)] = if section == 7 && bar == 3 {
        &[(0, 14, 0)]
    } else if section == 4 {
        &[(0, 7, 0), (10, 5, 7)]
    } else if (section + bar).is_multiple_of(2) {
        &[(0, 3, 0), (4, 2, 0), (7, 3, 7), (12, 3, 0)]
    } else {
        &[(0, 5, 0), (6, 2, 7), (9, 2, 12), (12, 4, 7)]
    };
    for (start, len, interval) in pattern {
        notes.push(note(
            at + start,
            *len,
            (root as i8 + interval - 12) as u8,
            if *start == 0 { 102 } else { 82 },
        ));
    }
}

// Keep the pad below the foreground and choose inversions by voice-leading distance.
fn harmony_voicing(chord: Chord, previous: [u8; 4]) -> [u8; 4] {
    let root = 48 + chord.root % 12;
    let base = chord.tones.map(|interval| root + interval as u8);
    let mut candidates = Vec::new();
    for inversion in 0..4 {
        let mut pitches = base;
        for pitch in pitches.iter_mut().take(inversion) {
            *pitch += 12;
        }
        pitches.sort_unstable();
        for shift in [-12_i16, 0] {
            let shifted = pitches.map(|p| (i16::from(p) + shift) as u8);
            if shifted[0] >= 48 && shifted[3] <= 71 {
                candidates.push(shifted);
            }
        }
    }
    candidates
        .into_iter()
        .min_by_key(|pitches| {
            pitches
                .iter()
                .zip(previous)
                .map(|(p, old)| u16::from(p.abs_diff(old)))
                .sum::<u16>()
        })
        .expect("a closed chord voicing fits the accompaniment register")
}

fn sampler_bar<F: Fn(i64, i64, u8, u8) -> Note>(
    notes: &mut Vec<Note>,
    at: i64,
    harmony: &Chord,
    section: usize,
    shape: u8,
    previous: &mut u8,
    note: &F,
) {
    // One recognizable rhythm per song. Answer the lead in its gaps instead of
    // rotating unrelated arpeggios and octave displacements on every bar.
    let patterns: [&[(i64, i64, usize)]; 3] = [
        &[(3, 2, 0), (13, 2, 2)],
        &[(6, 2, 1), (14, 1, 2)],
        &[(6, 1, 0), (12, 2, 2)],
    ];
    if section == 7 && at == 48 {
        return;
    }
    for (index, (start, len, tone)) in patterns[shape as usize].iter().enumerate() {
        if section == 4 && index > 0 {
            continue;
        }
        let pc = (harmony.root + harmony.tones[*tone] as u8) % 12;
        let pitch = (55_u8..=71)
            .filter(|p| {
                harmony
                    .tones
                    .iter()
                    .any(|t| (harmony.root + *t as u8) % 12 == p % 12)
            })
            .min_by_key(|p| u16::from(p.abs_diff(*previous)) * 3 + if p % 12 == pc { 0 } else { 4 })
            .expect("motif chord tone");
        *previous = pitch;
        notes.push(note(
            at + start,
            *len,
            pitch,
            if section == 6 { 72 } else { 62 },
        ));
    }
}

#[derive(Clone, Copy)]
enum LeadPitch {
    Chord(usize),
    ApproachBelow(usize),
    ApproachAbove(usize),
}

#[derive(Clone, Copy)]
struct LeadEvent {
    step: i64,
    len: i64,
    pitch: LeadPitch,
    velocity: u8,
}

const fn lead(step: i64, len: i64, pitch: LeadPitch, velocity: u8) -> LeadEvent {
    LeadEvent {
        step,
        len,
        pitch,
        velocity,
    }
}

const PRISM_LEAD_A: &[LeadEvent] = &[
    lead(0, 3, LeadPitch::Chord(2), 92),
    lead(4, 2, LeadPitch::Chord(2), 84),
    lead(7, 1, LeadPitch::ApproachBelow(2), 72),
    lead(8, 5, LeadPitch::Chord(2), 90),
    lead(14, 2, LeadPitch::Chord(2), 76),
    lead(16, 4, LeadPitch::Chord(1), 88),
    lead(22, 2, LeadPitch::Chord(1), 80),
    lead(25, 1, LeadPitch::ApproachBelow(0), 70),
    lead(26, 5, LeadPitch::Chord(0), 88),
    lead(32, 3, LeadPitch::Chord(1), 90),
    lead(36, 3, LeadPitch::Chord(1), 82),
    lead(41, 1, LeadPitch::ApproachAbove(1), 70),
    lead(42, 4, LeadPitch::Chord(1), 86),
    lead(47, 1, LeadPitch::Chord(1), 74),
    lead(48, 4, LeadPitch::Chord(2), 92),
    lead(54, 2, LeadPitch::Chord(2), 82),
    lead(57, 1, LeadPitch::ApproachAbove(0), 70),
    lead(58, 6, LeadPitch::Chord(0), 88),
];

const PRISM_LEAD_B: &[LeadEvent] = &[
    lead(0, 4, LeadPitch::Chord(1), 90),
    lead(6, 2, LeadPitch::Chord(1), 78),
    lead(9, 1, LeadPitch::ApproachBelow(3), 70),
    lead(10, 4, LeadPitch::Chord(3), 88),
    lead(15, 1, LeadPitch::Chord(3), 74),
    lead(16, 3, LeadPitch::Chord(2), 88),
    lead(20, 3, LeadPitch::Chord(2), 82),
    lead(25, 1, LeadPitch::ApproachAbove(1), 70),
    lead(26, 5, LeadPitch::Chord(1), 88),
    lead(32, 4, LeadPitch::Chord(0), 91),
    lead(38, 2, LeadPitch::Chord(0), 80),
    lead(41, 1, LeadPitch::ApproachBelow(2), 70),
    lead(42, 5, LeadPitch::Chord(2), 87),
    lead(48, 3, LeadPitch::Chord(3), 91),
    lead(52, 2, LeadPitch::Chord(3), 81),
    lead(55, 1, LeadPitch::ApproachBelow(3), 70),
    lead(56, 4, LeadPitch::Chord(3), 86),
    lead(62, 2, LeadPitch::Chord(0), 90),
];

const PAPER_LEAD_A: &[LeadEvent] = &[
    lead(0, 5, LeadPitch::Chord(1), 88),
    lead(7, 1, LeadPitch::ApproachBelow(1), 68),
    lead(8, 6, LeadPitch::Chord(1), 86),
    lead(16, 4, LeadPitch::Chord(3), 86),
    lead(22, 2, LeadPitch::Chord(3), 76),
    lead(27, 1, LeadPitch::ApproachAbove(1), 68),
    lead(28, 4, LeadPitch::Chord(1), 84),
    lead(32, 6, LeadPitch::Chord(1), 90),
    lead(39, 2, LeadPitch::Chord(1), 76),
    lead(43, 1, LeadPitch::ApproachBelow(3), 68),
    lead(44, 4, LeadPitch::Chord(3), 86),
    lead(48, 5, LeadPitch::Chord(2), 88),
    lead(55, 1, LeadPitch::ApproachAbove(0), 68),
    lead(56, 3, LeadPitch::Chord(0), 80),
    lead(60, 4, LeadPitch::Chord(0), 88),
];

const PAPER_LEAD_B: &[LeadEvent] = &[
    lead(0, 4, LeadPitch::Chord(2), 87),
    lead(5, 3, LeadPitch::Chord(2), 78),
    lead(11, 1, LeadPitch::ApproachBelow(2), 68),
    lead(12, 4, LeadPitch::Chord(2), 85),
    lead(16, 6, LeadPitch::Chord(1), 88),
    lead(23, 2, LeadPitch::Chord(1), 76),
    lead(27, 1, LeadPitch::ApproachAbove(1), 68),
    lead(28, 4, LeadPitch::Chord(1), 84),
    lead(32, 5, LeadPitch::Chord(3), 89),
    lead(39, 1, LeadPitch::ApproachBelow(3), 68),
    lead(40, 5, LeadPitch::Chord(3), 84),
    lead(46, 2, LeadPitch::Chord(3), 76),
    lead(48, 4, LeadPitch::Chord(1), 88),
    lead(54, 2, LeadPitch::Chord(1), 78),
    lead(59, 1, LeadPitch::ApproachAbove(0), 68),
    lead(60, 4, LeadPitch::Chord(0), 88),
];

const TIDAL_LEAD_A: &[LeadEvent] = &[
    lead(0, 2, LeadPitch::Chord(0), 91),
    lead(3, 2, LeadPitch::Chord(0), 78),
    lead(7, 1, LeadPitch::ApproachBelow(0), 70),
    lead(8, 3, LeadPitch::Chord(0), 88),
    lead(13, 3, LeadPitch::Chord(0), 78),
    lead(16, 3, LeadPitch::Chord(2), 90),
    lead(21, 2, LeadPitch::Chord(2), 78),
    lead(25, 1, LeadPitch::ApproachAbove(2), 70),
    lead(26, 4, LeadPitch::Chord(2), 86),
    lead(32, 2, LeadPitch::Chord(1), 90),
    lead(35, 3, LeadPitch::Chord(1), 78),
    lead(41, 1, LeadPitch::ApproachBelow(1), 70),
    lead(42, 4, LeadPitch::Chord(1), 87),
    lead(48, 3, LeadPitch::Chord(2), 91),
    lead(53, 2, LeadPitch::Chord(2), 78),
    lead(57, 1, LeadPitch::ApproachAbove(0), 70),
    lead(58, 6, LeadPitch::Chord(0), 88),
];

const TIDAL_LEAD_B: &[LeadEvent] = &[
    lead(0, 3, LeadPitch::Chord(2), 90),
    lead(5, 2, LeadPitch::Chord(2), 78),
    lead(9, 1, LeadPitch::ApproachAbove(2), 70),
    lead(10, 4, LeadPitch::Chord(2), 86),
    lead(16, 2, LeadPitch::Chord(3), 90),
    lead(19, 3, LeadPitch::Chord(3), 78),
    lead(25, 1, LeadPitch::ApproachBelow(3), 70),
    lead(26, 5, LeadPitch::Chord(3), 86),
    lead(32, 3, LeadPitch::Chord(0), 91),
    lead(37, 2, LeadPitch::Chord(0), 79),
    lead(41, 1, LeadPitch::ApproachBelow(0), 70),
    lead(42, 4, LeadPitch::Chord(0), 87),
    lead(48, 2, LeadPitch::Chord(3), 90),
    lead(51, 3, LeadPitch::Chord(3), 78),
    lead(57, 1, LeadPitch::ApproachAbove(0), 70),
    lead(58, 6, LeadPitch::Chord(0), 88),
];

fn lead_section<F: Fn(i64, i64, u8, u8) -> Note>(
    notes: &mut Vec<Note>,
    progression: &[Chord; 4],
    section: usize,
    song: DemoSong,
    note: &F,
) {
    if section == 4 {
        for (bar, chord) in progression.iter().enumerate() {
            notes.push(note(bar as i64 * 16, 10, chord.root % 12 + 72, 72));
        }
        return;
    }
    let use_a = matches!(section, 0 | 1 | 5 | 7);
    let pattern = match (song.sample_shape, use_a) {
        (0, true) => PRISM_LEAD_A,
        (0, false) => PRISM_LEAD_B,
        (1, true) => PAPER_LEAD_A,
        (1, false) => PAPER_LEAD_B,
        (2, true) => TIDAL_LEAD_A,
        _ => TIDAL_LEAD_B,
    };
    for (index, source) in pattern.iter().enumerate() {
        let mut event = *source;
        if section == 7 && event.step >= 48 {
            continue;
        }
        if section == 0 && event.step < 32 {
            continue;
        }
        let bar = (event.step / 16) as usize;
        let harmony = progression[bar];
        let chord_tone = match event.pitch {
            LeadPitch::Chord(tone)
            | LeadPitch::ApproachBelow(tone)
            | LeadPitch::ApproachAbove(tone) => tone,
        };
        let chord_pc = (harmony.root as i8 + harmony.tones[chord_tone]).rem_euclid(12) as u8;
        let pitch_class = match event.pitch {
            LeadPitch::Chord(_) => chord_pc,
            LeadPitch::ApproachBelow(_) => scale_neighbour(song, chord_pc, -1),
            LeadPitch::ApproachAbove(_) => scale_neighbour(song, chord_pc, 1),
        };
        let pitch = pitch_class + 72;
        // The repeated phrase stays identifiable. Later statements alter only
        // the ending and intensity rather than replacing its rhythm wholesale.
        if matches!(section, 3 | 6) && index + 1 == pattern.len() {
            event.len = (64 - event.step).max(event.len);
        }
        let velocity = if section == 6 {
            event.velocity.saturating_add(5)
        } else if section == 5 {
            event.velocity.saturating_sub(5)
        } else {
            event.velocity
        };
        notes.push(note(event.step, event.len, pitch, velocity));
    }
    if section == 7 {
        notes.push(note(48, 14, progression[3].root % 12 + 72, 82));
    }
}

// Voice the whole melody together. Prefer the written chord tone, but permit
// another chord tone to avoid register drift. Passing tones resolve by step,
// and the final tonic is fixed. This runs only during template construction.
fn voice_lead_phrase(notes: &mut [Note], progression: &[Chord], center: u8) {
    if notes.is_empty() {
        return;
    }
    let candidates: Vec<Vec<u8>> = notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let chord = progression[(n.start.get() / (4 * TICKS_PER_QUARTER)) as usize];
            let is_chord = |pc| {
                chord
                    .tones
                    .iter()
                    .any(|t| (chord.root + *t as u8) % 12 == pc)
            };
            (72_u8..=88)
                .filter(|p| {
                    p % 12 == n.key % 12
                        || (i + 1 < notes.len() && is_chord(n.key % 12) && is_chord(p % 12))
                })
                .collect()
        })
        .collect();
    let mut costs: Vec<Vec<u32>> = candidates.iter().map(|p| vec![u32::MAX; p.len()]).collect();
    let mut parents: Vec<Vec<usize>> = candidates.iter().map(|p| vec![0; p.len()]).collect();
    let preference = |i: usize, pitch: u8| {
        u32::from(pitch.abs_diff(center))
            + if pitch % 12 == notes[i].key % 12 {
                0
            } else {
                24
            }
    };
    for (j, pitch) in candidates[0].iter().enumerate() {
        costs[0][j] = preference(0, *pitch);
    }
    for i in 1..notes.len() {
        let bar = (notes[i - 1].start.get() / (4 * TICKS_PER_QUARTER)) as usize;
        let chord = progression[bar];
        let passing = !chord
            .tones
            .iter()
            .any(|t| (chord.root + *t as u8) % 12 == notes[i - 1].key % 12);
        for (j, pitch) in candidates[i].iter().enumerate() {
            for (k, last) in candidates[i - 1].iter().enumerate() {
                let distance = pitch.abs_diff(*last);
                if distance > if passing { 2 } else { 7 } || costs[i - 1][k] == u32::MAX {
                    continue;
                }
                let cost = costs[i - 1][k] + u32::from(distance) * 4 + preference(i, *pitch);
                if cost < costs[i][j] {
                    costs[i][j] = cost;
                    parents[i][j] = k;
                }
            }
        }
    }
    let mut j = (0..candidates[notes.len() - 1].len())
        .min_by_key(|j| costs[notes.len() - 1][*j])
        .expect("nonempty lead register");
    assert_ne!(
        costs[notes.len() - 1][j],
        u32::MAX,
        "lead phrase must have a smooth voicing"
    );
    for i in (0..notes.len()).rev() {
        notes[i].key = candidates[i][j];
        j = parents[i][j];
    }
}

fn scale_neighbour(song: DemoSong, target: u8, direction: i8) -> u8 {
    for distance in 1..=3 {
        let candidate = (target as i8 + direction * distance).rem_euclid(12) as u8;
        if song
            .scale
            .iter()
            .any(|degree| (song.scale_root as i8 + degree).rem_euclid(12) as u8 == candidate)
        {
            return candidate;
        }
    }
    target
}

fn load_sample_instrument(
    bus: &mut CommandBus,
    project_dir: &Path,
    instance: InstanceId,
    instrument: &SampleInstrument,
    role: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    // Use the same provenance-reviewed CC0 multisamples and measured tuning as
    // the sampler's starter instruments. Three roots avoid stretching one
    // recording across the whole keyboard, which is especially audible on
    // bass, piano, and the lead instruments.
    let staging = tempfile::tempdir()?;
    let importer = float_media::MediaImportService::new(project_dir, 48_000);
    let mut commands = Vec::with_capacity(instrument.zones.len() * 4);
    for (index, zone) in instrument.zones.iter().enumerate() {
        let source = staging.path().join(zone.file_name);
        fs::write(&source, zone.bytes)?;
        let media_id = MediaId::from_uuid(Uuid::new_v4());
        let imported = importer.import_wav(&source, media_id)?;
        commands.extend([
            Command::AddMediaAsset(AddMediaAsset {
                asset: imported.asset().clone(),
            }),
            Command::SetPluginMedia(SetPluginMedia {
                instance,
                slot: u32::try_from(index).expect("factory instrument zone fits u32"),
                media: Some(media_id),
            }),
            Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: format!("zone{}_root_note", index + 1),
                value: zone.root_note,
            }),
            Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: format!("zone{}_tune", index + 1),
                value: zone.tune,
            }),
        ]);
    }
    bus.apply_batch(
        Batch::new(format!("Load {} {role}", instrument.name), commands),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 32),
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn factory_samples_render_finite_non_silent_audio() {
        for (id, tempo) in [("pulse", 112.0), ("keys", 92.0), ("layers", 126.0)] {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join(id);
            create_project_from_template(
                root.path(),
                &format!("factory:{id}"),
                &destination,
                "test",
            )
            .unwrap();
            let (service, rt, _) = crate::open_project_service(&destination, "test").unwrap();
            for section in 0..8 {
                let start = ((section * 16) as f64 * 48_000.0 * 60.0 / tempo) as u64;
                let render = service.render_current(start, start + 96_000).unwrap();
                assert!(render.warnings.is_empty(), "{id}: {:?}", render.warnings);
                assert!(render.samples.iter().all(|v| v.is_finite()));
                let peak = render
                    .samples
                    .iter()
                    .fold(0.0_f32, |peak, v| peak.max(v.abs()));
                let rms = (render
                    .samples
                    .iter()
                    .map(|value| f64::from(*value).powi(2))
                    .sum::<f64>()
                    / render.samples.len() as f64)
                    .sqrt();
                assert!(peak < 0.99, "{id} section {section} clips at {peak}");
                assert!(rms > 0.0001, "{id} section {section} is silent");
            }
            drop(rt);
            let service = match std::sync::Arc::try_unwrap(service) {
                Ok(service) => service,
                Err(_) => panic!("test owns service"),
            };
            service.shutdown().unwrap();
        }
    }

    #[test]
    fn every_demo_is_a_full_arrangement_with_varied_music_and_sound_design() {
        for id in ["pulse", "keys", "layers"] {
            let project = factory_project(id).unwrap();
            let names: Vec<_> = project.tracks().iter().map(|track| track.name()).collect();
            assert_eq!(names.len(), 6, "{id}");
            for (name, role) in
                names
                    .iter()
                    .zip(["Drums", "Bass", "Harmony", "Motif", "Lead", "Atmosphere"])
            {
                assert!(
                    name.starts_with(role),
                    "{id}: {name} should be the {role} track"
                );
            }
            assert!(
                project
                    .tracks()
                    .iter()
                    .all(|track| !track.clips().is_empty())
            );
            assert!(
                project
                    .tracks()
                    .iter()
                    .all(|track| track.chain().len() >= 2)
            );
            assert!(
                project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.clips())
                    .count()
                    >= 40,
                "{id} needs section-level clips"
            );

            let plugins: HashSet<_> = project
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .map(|effect| effect.plugin_id().id.as_str())
                .collect();
            for required in [
                "float.synth",
                "float.drums",
                "float.sampler",
                "float.eq",
                "float.comp",
                "float.reverb",
                "float.delay",
            ] {
                assert!(plugins.contains(required), "{id} is missing {required}");
            }
            for role in ["Bass", "Harmony", "Motif", "Lead"] {
                let track = project
                    .tracks()
                    .iter()
                    .find(|track| track.name().starts_with(role))
                    .unwrap();
                assert_eq!(
                    track.chain()[0].plugin_id().id.as_str(),
                    "float.sampler",
                    "{id}: {role} should use a recorded instrument"
                );
                assert_eq!(
                    track.chain()[0]
                        .media_slots()
                        .iter()
                        .filter(|slot| slot.is_some())
                        .count(),
                    3,
                    "{id}: {role} needs low, middle, and high samples"
                );
            }
            let harmony = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Harmony"))
                .unwrap();
            let harmonic_pitch_classes: HashSet<_> = harmony
                .clips()
                .iter()
                .flat_map(|clip| match &clip.content {
                    ClipContent::Midi(content) => {
                        content.notes.iter().map(|n| n.key % 12).collect()
                    }
                    _ => Vec::new(),
                })
                .collect();
            assert!(
                // Seven diatonic classes are enough; chromaticism is not a quality gate.
                harmonic_pitch_classes.len() >= 7,
                "{id} harmony is too static"
            );

            let lead = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Lead"))
                .unwrap();
            let lead_notes: Vec<_> = lead
                .clips()
                .iter()
                .flat_map(|clip| match &clip.content {
                    ClipContent::Midi(content) => content.notes.iter().collect(),
                    _ => Vec::new(),
                })
                .collect();
            let lead_pitches: HashSet<_> = lead_notes.iter().map(|note| note.key).collect();
            let lead_lengths: HashSet<_> = lead_notes.iter().map(|note| note.len.get()).collect();
            assert!(
                // Keep a singable register; do not require 16 distinct pitches.
                lead_pitches.len() >= 7,
                "{id} melody has too little pitch variety: {} pitches",
                lead_pitches.len()
            );
            assert!(
                lead_lengths.len() >= 5,
                "{id} melody has too little rhythmic variety"
            );

            let sampler = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Motif"))
                .unwrap();
            assert_eq!(
                sampler.chain()[0]
                    .media_slots()
                    .iter()
                    .filter(|slot| slot.is_some())
                    .count(),
                3,
                "{id} motif should use a three-zone instrument"
            );
            assert_eq!(
                project.pool().len(),
                12,
                "{id} should own four multisamples"
            );
        }
    }

    #[test]
    fn demo_leads_anchor_strong_beats_to_the_chords_and_move_smoothly() {
        for id in ["pulse", "keys", "layers"] {
            let song = DemoSong::from_id(id).unwrap();
            let project = factory_project(id).unwrap();
            let lead = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Lead"))
                .unwrap();
            let mut timeline = Vec::new();

            for clip in lead.clips() {
                let ClipPlacement::Musical { start } = clip.placement else {
                    panic!("{id} lead clip must use musical placement");
                };
                let section = (start.get() / (16 * TICKS_PER_QUARTER)) as usize;
                let ClipContent::Midi(content) = &clip.content else {
                    panic!("{id} lead clip must contain MIDI");
                };
                for note in &content.notes {
                    let step = note.start.get() / (TICKS_PER_QUARTER / 4);
                    let bar = (step / 16) as usize;
                    let chord = song.progression[section][bar];
                    let chord_tones: HashSet<_> = chord
                        .tones
                        .iter()
                        .map(|interval| (chord.root as i8 + interval).rem_euclid(12) as u8)
                        .collect();
                    let is_chord_tone = chord_tones.contains(&(note.key % 12));
                    if step % 4 == 0 {
                        assert!(
                            is_chord_tone,
                            "{id} section {section} bar {bar} puts non-chord pitch {} on a strong beat",
                            note.key
                        );
                    }
                    timeline.push((start.get() + note.start.get(), note.key, is_chord_tone));
                }
            }

            timeline.sort_unstable();
            for pair in timeline.windows(2) {
                let section_boundary = pair[1].0 % (16 * TICKS_PER_QUARTER) == 0;
                assert!(
                    pair[0].1.abs_diff(pair[1].1) <= if section_boundary { 9 } else { 7 },
                    "{id} lead jumps from {} at {} to {} at {}",
                    pair[0].1,
                    pair[0].0,
                    pair[1].1,
                    pair[1].0
                );
                if !pair[0].2 {
                    assert!(
                        pair[1].2 && pair[0].1.abs_diff(pair[1].1) <= 2,
                        "{id} non-chord pitch {} does not resolve by step to a chord tone",
                        pair[0].1
                    );
                }
            }
        }
    }

    #[test]
    fn demo_forms_repeat_recognizable_a_and_b_material() {
        for id in ["pulse", "keys", "layers"] {
            let song = DemoSong::from_id(id).unwrap();
            assert_eq!(song.progression[0], song.progression[1], "{id}: intro/A");
            assert_eq!(song.progression[1], song.progression[5], "{id}: A/A-prime");
            assert_eq!(song.progression[2], song.progression[3], "{id}: B/B-prime");
            assert_eq!(song.progression[2], song.progression[6], "{id}: B/final B");

            let project = factory_project(id).unwrap();
            let lead = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Lead"))
                .unwrap();
            let signature = |section: usize, before_step: i64| {
                let ClipContent::Midi(content) = &lead.clips()[section].content else {
                    panic!("lead is MIDI")
                };
                content
                    .notes
                    .iter()
                    .filter(|note| note.start.get() < before_step * TICKS_PER_QUARTER / 4)
                    .map(|note| (note.start, note.len, note.key % 12))
                    .collect::<Vec<_>>()
            };
            assert_eq!(signature(1, 64), signature(5, 64), "{id}: A material");
            // B-prime changes only its last bar, leaving three bars that make
            // the return immediately recognizable.
            assert_eq!(signature(2, 48), signature(3, 48), "{id}: B material");
            assert_eq!(signature(2, 48), signature(6, 48), "{id}: final B return");
        }
    }

    #[test]
    fn demo_melodies_use_static_centers_and_recover_from_leaps() {
        for id in ["pulse", "keys", "layers"] {
            let project = factory_project(id).unwrap();
            let lead = project
                .tracks()
                .iter()
                .find(|track| track.name().starts_with("Lead"))
                .unwrap();
            let mut within_bar_pairs = 0;
            let mut repeated_pairs = 0;
            for clip in lead.clips() {
                let ClipContent::Midi(content) = &clip.content else {
                    panic!("lead is MIDI")
                };
                for pair in content.notes.windows(2) {
                    let first_bar = pair[0].start.get() / (4 * TICKS_PER_QUARTER);
                    let second_bar = pair[1].start.get() / (4 * TICKS_PER_QUARTER);
                    if first_bar == second_bar {
                        within_bar_pairs += 1;
                        repeated_pairs += usize::from(pair[0].key == pair[1].key);
                    }
                }
                for notes in content.notes.windows(3) {
                    let first = i16::from(notes[1].key) - i16::from(notes[0].key);
                    let recovery = i16::from(notes[2].key) - i16::from(notes[1].key);
                    if first.unsigned_abs() > 5 {
                        assert!(
                            recovery == 0 || first.signum() != recovery.signum(),
                            "{id}: leap {}→{} continues in the same direction to {}",
                            notes[0].key,
                            notes[1].key,
                            notes[2].key
                        );
                    }
                }
            }
            assert!(
                repeated_pairs * 4 >= within_bar_pairs,
                "{id}: only {repeated_pairs}/{within_bar_pairs} within-bar transitions repeat a pitch"
            );
        }
    }

    #[test]
    fn demo_foreground_and_accompaniment_have_separate_registers() {
        for id in ["pulse", "keys", "layers"] {
            let project = factory_project(id).unwrap();
            for track in project.tracks() {
                let mut pitches = Vec::new();
                for clip in track.clips() {
                    let ClipContent::Midi(content) = &clip.content else {
                        continue;
                    };
                    for note in &content.notes {
                        if track.name().starts_with("Lead") {
                            assert!(
                                note.key >= 72,
                                "{id}: lead drifts into accompaniment at {}",
                                note.key
                            );
                        }
                        if track.name().starts_with("Motif") {
                            assert!(
                                (55..=71).contains(&note.key),
                                "{id}: motif competes with lead at {}",
                                note.key
                            );
                            pitches.push(note.key);
                        }
                    }
                }
                for pair in pitches.windows(2) {
                    assert!(
                        pair[0].abs_diff(pair[1]) <= 7,
                        "{id}: accompaniment leaps {pair:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn demo_drums_build_fill_and_finish_instead_of_repeating() {
        for id in ["pulse", "keys", "layers"] {
            let project = factory_project(id).unwrap();
            let drums = project
                .tracks()
                .iter()
                .find(|t| t.name() == "Drums")
                .unwrap();
            let notes: Vec<_> = drums
                .clips()
                .iter()
                .map(|clip| {
                    let ClipContent::Midi(content) = &clip.content else {
                        panic!("MIDI")
                    };
                    &content.notes
                })
                .collect();
            assert!(
                notes[6].len() > notes[1].len(),
                "{id}: final chorus needs more energy"
            );
            assert!(
                notes[4].len() < notes[1].len(),
                "{id}: breakdown needs space"
            );
            for section in [0, 1, 2, 3, 5, 6] {
                assert!(
                    notes[section]
                        .iter()
                        .any(|n| n.start.get() >= 60 * TICKS_PER_QUARTER / 4
                            && [41, 45, 48].contains(&n.key)),
                    "{id}: section {section} has no tom turnaround"
                );
            }
            assert!(
                notes[7]
                    .iter()
                    .all(|n| n.start.get() < 49 * TICKS_PER_QUARTER / 4),
                "{id}: ending keeps drumming past the final downbeat"
            );
        }
    }

    #[test]
    fn demo_notes_fit_bars_and_end_on_the_tonic() {
        for id in ["pulse", "keys", "layers"] {
            let song = DemoSong::from_id(id).unwrap();
            let project = factory_project(id).unwrap();
            for track in project.tracks() {
                for clip in track.clips() {
                    let ClipContent::Midi(content) = &clip.content else {
                        panic!("MIDI")
                    };
                    let mut ordered: Vec<_> = content.notes.iter().collect();
                    ordered.sort_by_key(|n| n.start);
                    for n in &ordered {
                        assert!(n.start.get() >= 0 && n.len.get() > 0);
                        assert!(
                            n.start.get() + n.len.get() <= content.local_len.get(),
                            "{id}: note crosses clip end"
                        );
                        let bar_end =
                            (n.start.get() / (4 * TICKS_PER_QUARTER) + 1) * 4 * TICKS_PER_QUARTER;
                        assert!(
                            n.start.get() + n.len.get() <= bar_end,
                            "{id}: note crosses harmony change"
                        );
                    }
                    if track.name().starts_with("Lead")
                        || track.name().starts_with("Bass")
                        || track.name().starts_with("Motif")
                    {
                        for pair in ordered.windows(2) {
                            assert!(
                                pair[0].start.get() + pair[0].len.get() <= pair[1].start.get(),
                                "{id}: overlapping {} notes",
                                track.name()
                            );
                        }
                    }
                }
                if track.name().starts_with("Lead") {
                    let ClipContent::Midi(last) = &track.clips().last().unwrap().content else {
                        panic!("MIDI")
                    };
                    assert_eq!(
                        last.notes.last().unwrap().key % 12,
                        song.scale_root,
                        "{id}: unresolved ending"
                    );
                }
            }
        }
        let song = DemoSong::from_id("layers").unwrap();
        for chord in song.progression.iter().flatten() {
            let in_scale = |pitch| {
                song.scale
                    .iter()
                    .any(|degree| (song.scale_root + *degree as u8) % 12 == pitch % 12)
            };
            assert!(in_scale(chord.root), "Tidal chord root is outside F# minor");
            for tone in chord.tones {
                // C#7 uses E# as the intentional harmonic-minor leading tone.
                assert!(in_scale(chord.root + tone as u8) || (chord.root % 12 == 1 && tone == 4));
            }
        }
    }

    #[test]
    fn factory_entries_instantiate_and_user_copy_roundtrips() {
        let root = tempfile::tempdir().unwrap();
        for entry in list_project_templates(root.path()).unwrap() {
            let destination = root.path().join(entry.factory_key.as_ref().unwrap());
            let project =
                create_project_from_template(root.path(), &entry.id, &destination, "test").unwrap();
            assert!(
                float_persist::load_project(&destination)
                    .into_loaded()
                    .is_some()
            );
            if entry.kind == ProjectTemplateKind::Sample {
                assert!(project.tracks().iter().any(|t| !t.clips().is_empty()));
            }
            let saved = save_project_template(
                root.path(),
                &destination,
                &project,
                "My starting point",
                "Saved",
                "test",
            )
            .unwrap();
            let copy = root
                .path()
                .join(format!("{}-copy", entry.factory_key.unwrap()));
            let restored =
                create_project_from_template(root.path(), &saved.id, &copy, "test").unwrap();
            assert_eq!(project.tracks(), restored.tracks());
            assert_ne!(project.meta().project_id(), restored.meta().project_id());
        }
        assert_eq!(
            list_project_templates(root.path()).unwrap().len(),
            FACTORY.len() * 2
        );
    }

    #[test]
    fn unknown_ids_and_empty_names_do_not_create_projects() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("new");
        for id in ["factory:missing", "user:../../outside", "/tmp/project"] {
            assert!(create_project_from_template(root.path(), id, &destination, "test").is_err());
            assert!(!destination.exists());
        }
        assert!(
            save_project_template(
                root.path(),
                root.path(),
                &factory_project("empty").unwrap(),
                " ",
                "",
                "test"
            )
            .is_err()
        );
    }
}
