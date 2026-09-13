//! Factory starting points and user-owned, self-contained project templates.

use std::fs;
use std::path::{Path, PathBuf};

use float_core::{
    Actor, AddClip, AddTrack, ApplyContext, Batch, BeatTick, ClipContent, ClipExtent, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, InsertEffect, InstanceId, MidiClipContent,
    MixerState, Note, PermissionLevel, Project, ProjectId, ProjectMeta, SetEffectParam,
    TICKS_PER_QUARTER, TempoMap, TimeSignature, Timestamp, TrackId, TrackKind,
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
        "Neon night",
        "A 24-bar arrangement with synth drums, bass, chords and a lead.",
        ProjectTemplateKind::Sample,
    ),
    (
        "keys",
        "Evening keys",
        "An eight-bar melodic synth sketch.",
        ProjectTemplateKind::Sample,
    ),
    (
        "layers",
        "Three layers",
        "Bass, harmony and melody with built-in effects.",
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
                "layers" => vec![
                    "builtin:float.synth".into(),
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
        let project = factory_project(factory)?;
        return Ok(float_persist::copy_project_snapshot(
            config_dir,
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

fn factory_project(id: &str) -> Result<Project, ProjectTemplateError> {
    if !FACTORY.iter().any(|entry| entry.0 == id) {
        return Err(ProjectTemplateError::NotFound);
    }
    build_factory(id).map_err(|_| ProjectTemplateError::InvalidProject)
}

fn build_factory(id: &str) -> Result<Project, Box<dyn std::error::Error>> {
    let rate = 48_000;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        rate,
        TempoMap::constant(rate, if id == "keys" { 90.0 } else { 120.0 })?,
        TimeSignature::new(4, 4)?,
    )?;
    let mut bus = CommandBus::new(Project::new(meta, vec![], MixerState::default(), vec![])?);
    if id == "pulse" {
        add_neon_night(&mut bus)?;
        return Ok(bus.project().clone());
    }
    let names: &[&str] = match id {
        "empty" => &[],
        "recording" => &["Voice", "Instrument"],
        "mixing" => &["Drums", "Bass", "Music", "Voice"],
        "beat" | "pulse" => &["Bass", "Pulse"],
        "keys" => &["Keys"],
        _ => &["Bass", "Harmony", "Melody"],
    };
    let audio = matches!(id, "recording" | "mixing");
    let sample = matches!(id, "pulse" | "keys" | "layers");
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

/// Build a complete, editable arrangement from the instruments Float ships today.
///
/// The current built-in synth has no sampled drum kit, so the three drum tracks use
/// short synth envelopes rather than claiming to contain acoustic drum samples.
fn add_neon_night(bus: &mut CommandBus) -> Result<(), Box<dyn std::error::Error>> {
    let mut commands = Vec::new();
    let sections: &[(i64, &[i8])] = &[
        (0, &[0, 5, 3, 7]),  // intro
        (16, &[0, 5, 3, 7]), // groove A
        (32, &[0, 5, 3, 7]), // groove B
        (48, &[3, 0, 5, 7]), // lift
        (64, &[3, 0, 5, 7]), // breakdown
        (80, &[0, 5, 3, 7]), // finale
    ];

    let add_track = |commands: &mut Vec<Command>,
                     name: &str,
                     waveform: f64,
                     gain: f64,
                     attack: f64,
                     decay: f64,
                     sustain: f64,
                     release: f64,
                     cutoff: f64| {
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
            plugin_id: "builtin:float.synth".into(),
            at: 0,
        }));
        for (param_id, value) in [
            ("waveform", waveform),
            ("gain_db", gain),
            ("attack_ms", attack),
            ("decay_ms", decay),
            ("sustain", sustain),
            ("release_ms", release),
            ("filter_cutoff_hz", cutoff),
        ] {
            commands.push(Command::SetEffectParam(SetEffectParam {
                instance,
                param_id: param_id.into(),
                value,
            }));
        }
        track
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
    };

    let kick = add_track(
        &mut commands,
        "Kick",
        0.0,
        -15.0,
        0.1,
        70.0,
        0.0,
        20.0,
        180.0,
    );
    let snare = add_track(
        &mut commands,
        "Snare",
        1.0,
        -20.0,
        0.1,
        55.0,
        0.0,
        25.0,
        3_500.0,
    );
    let hats = add_track(
        &mut commands,
        "Hi-hat",
        3.0,
        -28.0,
        0.1,
        25.0,
        0.0,
        12.0,
        9_000.0,
    );
    let bass = add_track(
        &mut commands,
        "Bass",
        2.0,
        -19.0,
        4.0,
        160.0,
        0.55,
        110.0,
        900.0,
    );
    let chords = add_track(
        &mut commands,
        "Chords",
        1.0,
        -25.0,
        20.0,
        300.0,
        0.6,
        480.0,
        2_800.0,
    );
    let lead = add_track(
        &mut commands,
        "Lead",
        2.0,
        -27.0,
        8.0,
        180.0,
        0.45,
        220.0,
        4_200.0,
    );

    for (section_index, (start, progression)) in sections.iter().enumerate() {
        let is_intro = section_index == 0;
        let is_break = section_index == 4;
        let is_finale = section_index == 5;
        let mut kick_notes = Vec::new();
        let mut snare_notes = Vec::new();
        let mut hat_notes = Vec::new();
        let mut bass_notes = Vec::new();
        let mut chord_notes = Vec::new();
        let mut lead_notes = Vec::new();
        for (bar, degree) in progression.iter().enumerate() {
            let bar16 = (bar as i64) * 16;
            let root = (48_i8 + *degree) as u8;
            if !is_break || bar % 2 == 0 {
                kick_notes.push(note(bar16, 2, 36, if is_finale { 118 } else { 105 }));
                kick_notes.push(note(bar16 + 8, 2, 36, 96));
            }
            if !is_intro && (!is_break || bar == 3) {
                snare_notes.push(note(bar16 + 4, 2, 50, 92));
                snare_notes.push(note(bar16 + 12, 2, 50, 104));
            }
            if !is_break {
                for step in (0..16).step_by(if is_finale { 2 } else { 4 }) {
                    hat_notes.push(note(
                        bar16 + step,
                        1,
                        84,
                        if step % 8 == 0 { 82 } else { 58 },
                    ));
                }
            }
            for beat in [0, 4, 8, 12] {
                bass_notes.push(note(
                    bar16 + beat,
                    3,
                    root - 12,
                    if beat == 0 { 104 } else { 82 },
                ));
            }
            for interval in [0, 3, 7] {
                chord_notes.push(note(bar16, 14, (root as i8 + interval) as u8, 74));
            }
            if (!is_intro && !is_break) || is_finale {
                for (offset, interval) in [(0, 12), (4, 15), (8, 19), (12, 15)] {
                    lead_notes.push(note(bar16 + offset, 3, (root as i8 + interval) as u8, 84));
                }
            }
        }
        add_clip(&mut commands, kick, *start, 16, kick_notes);
        if !snare_notes.is_empty() {
            add_clip(&mut commands, snare, *start, 16, snare_notes);
        }
        if !hat_notes.is_empty() {
            add_clip(&mut commands, hats, *start, 16, hat_notes);
        }
        add_clip(&mut commands, bass, *start, 16, bass_notes);
        add_clip(&mut commands, chords, *start, 16, chord_notes);
        if !lead_notes.is_empty() {
            add_clip(&mut commands, lead, *start, 16, lead_notes);
        }
    }
    bus.apply_batch(
        Batch::new("Create Neon night sample arrangement", commands),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(0),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 512),
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_samples_render_finite_non_silent_audio() {
        for id in ["pulse", "keys", "layers"] {
            let project = factory_project(id).unwrap();
            let mut service =
                float_engine::EngineService::new(CommandBus::new(project), Default::default(), 256)
                    .unwrap();
            let render = service.render_current(0, 96_000).unwrap();
            assert!(render.warnings.is_empty(), "{id}: {:?}", render.warnings);
            assert!(
                render
                    .samples
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1.0)
            );
            assert!(
                render.samples.iter().any(|v| v.abs() > 0.001),
                "{id} is silent"
            );
            drop(service.take_rt_processor());
            service.shutdown().unwrap();
        }
    }

    #[test]
    fn neon_night_is_an_arranged_multitrack_song() {
        let project = factory_project("pulse").unwrap();
        let names: Vec<_> = project.tracks().iter().map(|track| track.name()).collect();
        assert_eq!(names, ["Kick", "Snare", "Hi-hat", "Bass", "Chords", "Lead"]);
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
                .all(|track| track.chain().len() == 1)
        );
        assert!(
            project
                .tracks()
                .iter()
                .flat_map(|track| track.clips())
                .count()
                >= 30
        );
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
