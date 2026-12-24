//! Factory starting points and user-owned, self-contained project templates.

use std::fs;
use std::path::{Path, PathBuf};

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, Command, CommandBus, CommandPolicy, InsertEffect,
    InstanceId, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, SetEffectParam,
    TempoMap, TimeSignature, Timestamp, TrackId, TrackKind,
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
    /// A bundled factory demo manifest could not be read.
    #[error(transparent)]
    Demo(#[from] crate::demos::DemoError),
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
        "kaleido",
        "Kaleidoscope Caravan",
        "A colorful, playful acoustic journey through folk, swing and tango.",
        ProjectTemplateKind::Sample,
    ),
    (
        "trailblazer",
        "Trailblazer Rush",
        "An exhilarating rush of driving band grooves and shimmering synths.",
        ProjectTemplateKind::Sample,
    ),
    (
        "fanfare",
        "Wild Fanfare",
        "An energetic dance track with bold brass and buoyant beats.",
        ProjectTemplateKind::Sample,
    ),
    (
        "pixel",
        "Pixel Lanterns",
        "A mellow chill tune with nostalgic game sounds, soft keys and gently swaying beats.",
        ProjectTemplateKind::Sample,
    ),
    (
        "midnight",
        "Midnight Runaway",
        "Flowing piano and lively rhythms paint a J-pop journey through the night.",
        ProjectTemplateKind::Sample,
    ),
];

/// Lists factory entries followed by valid user templates in stable name order.
pub fn list_project_templates(
    config_dir: &Path,
) -> Result<Vec<ProjectTemplateEntry>, ProjectTemplateError> {
    let mut result: Vec<_> = FACTORY
        .iter()
        .map(|(id, name, description, kind)| {
            Ok(ProjectTemplateEntry {
                id: format!("factory:{id}"),
                name: (*name).into(),
                description: (*description).into(),
                factory_key: Some((*id).into()),
                kind: *kind,
                user_created: false,
                required_plugins: match *id {
                    "empty" | "recording" => vec![],
                    "mixing" => vec!["builtin:float.eq".into()],
                    id if crate::demos::is_demo(id) => crate::demos::required_plugins(id)?,
                    _ => vec!["builtin:float.synth".into()],
                },
            })
        })
        .collect::<Result<Vec<_>, ProjectTemplateError>>()?;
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
    if crate::demos::is_demo(id) {
        return Ok(crate::demos::build_demo(id, project_dir)?);
    }
    let tempo = 120.0;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        rate,
        TempoMap::constant(rate, tempo)?,
        TimeSignature::new(4, 4)?,
    )?;
    let mut bus = CommandBus::new(Project::new(meta, vec![], MixerState::default(), vec![])?);
    let names: &[&str] = match id {
        "empty" => &[],
        "recording" => &["Voice", "Instrument"],
        "mixing" => &["Drums", "Bass", "Music", "Voice"],
        "beat" => &["Bass", "Pulse"],
        _ => &["Bass", "Harmony", "Melody"],
    };
    let audio = matches!(id, "recording" | "mixing");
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
                ("release_ms", 120.0),
            ] {
                commands.push(Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: param_id.into(),
                    value,
                }));
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks independent items on up to four threads. The next free thread
    /// takes the next item, because the songs differ widely in cost. At most
    /// four decoded songs are alive at once.
    fn for_each_parallel<T: Sync>(items: &[T], check: impl Fn(&T) + Sync) {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some(item) =
                        items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        check(item);
                    }
                });
            }
        });
    }

    /// Every installed demo builds from its manifest, needs no third-party
    /// plug-in, and renders finite, unclipped, non-silent audio in each section.
    #[test]
    fn factory_demos_build_offline_and_render_every_section() {
        for_each_parallel(crate::demos::DEMO_IDS, |id| {
            let Some(dir) = crate::demos::factory_dir() else {
                panic!("factory resources missing");
            };
            assert!(
                dir.join("demos").join(id).join("demo.json").is_file(),
                "factory demo {id} is listed but has no installed manifest"
            );
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join(id);
            let project = create_project_from_template(
                root.path(),
                &format!("factory:{id}"),
                &destination,
                "test",
            )
            .unwrap_or_else(|error| panic!("{id}: {error}"));
            if *id == "kaleido" {
                let trumpet = project
                    .tracks()
                    .iter()
                    .find(|track| track.name() == "Trumpet")
                    .expect("kaleido includes its Trumpet track");
                assert_eq!(trumpet.volume().get(), 9.0);
            }
            for effect in project.tracks().iter().flat_map(|t| t.chain()) {
                assert_eq!(
                    effect.plugin_id().backend,
                    float_core::PluginBackendKind::BuiltIn,
                    "{id} depends on {:?}",
                    effect.plugin_id()
                );
            }
            assert!(!project.markers().is_empty(), "{id} has no song map");
            let (service, rt, _) = crate::open_project_service(&destination, "test").unwrap();
            let rate = f64::from(project.meta().sample_rate());
            let tempo = project.meta().tempo_map();
            let sections: Vec<_> = project
                .markers()
                .iter()
                .filter_map(|marker| {
                    let float_core::ClipPlacement::Musical { start } = marker.position else {
                        return None;
                    };
                    let start = tempo.beat_to_sample(start).get() as u64 + (rate * 0.5) as u64;
                    Some((marker, start, start + rate as u64 * 2))
                })
                .collect();
            // Offline renders always run from the song origin, so one render per
            // section would repeat every earlier section. Render the song once
            // and check each section's own two seconds.
            let first = sections.iter().map(|section| section.1).min().unwrap();
            let last = sections.iter().map(|section| section.2).max().unwrap();
            let render = service.render_current(first, last).unwrap();
            assert!(render.warnings.is_empty(), "{id}: {:?}", render.warnings);
            assert_eq!(render.samples.len() as u64, (last - first) * 2, "{id}");
            for (marker, start, end) in sections {
                let samples =
                    &render.samples[((start - first) * 2) as usize..((end - first) * 2) as usize];
                assert!(samples.iter().all(|v| v.is_finite()));
                let peak = samples.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
                let rms = (samples.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>()
                    / samples.len() as f64)
                    .sqrt();
                assert!(peak <= 1.0, "{id} at {} clips at {peak}", marker.name);
                assert!(rms > 1.0e-4, "{id} at {} is silent", marker.name);
            }
            drop(rt);
            let Ok(service) = std::sync::Arc::try_unwrap(service) else {
                panic!("test owns service");
            };
            service.shutdown().unwrap();
        });
    }

    #[test]
    fn factory_entries_instantiate_and_user_copy_roundtrips() {
        let catalog = tempfile::tempdir().unwrap();
        let entries = list_project_templates(catalog.path()).unwrap();
        for_each_parallel(&entries, |entry| {
            // Each song has three self-contained media copies. Release them
            // before the next song instead of retaining every decoded demo.
            let root = tempfile::tempdir().unwrap();
            let key = entry.factory_key.clone().unwrap();
            let installed = crate::demos::factory_dir()
                .is_some_and(|dir| dir.join("demos").join(&key).join("demo.json").is_file());
            assert!(
                !crate::demos::is_demo(&key) || installed,
                "factory demo {key} is listed but has no installed manifest"
            );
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
            let copy = root.path().join(format!("{key}-copy"));
            let restored =
                create_project_from_template(root.path(), &saved.id, &copy, "test").unwrap();
            assert_eq!(project.tracks(), restored.tracks());
            assert_ne!(project.meta().project_id(), restored.meta().project_id());
            assert_eq!(
                list_project_templates(root.path()).unwrap().len(),
                FACTORY.len() + 1
            );
        });
    }

    #[test]
    fn user_template_listing_accumulates_all_saved_entries() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("empty");
        let project =
            create_project_from_template(root.path(), "factory:empty", &destination, "test")
                .unwrap();
        for entry in list_project_templates(root.path()).unwrap() {
            save_project_template(
                root.path(),
                &destination,
                &project,
                &entry.name,
                "Saved",
                "test",
            )
            .unwrap();
        }
        assert_eq!(
            list_project_templates(root.path()).unwrap().len(),
            FACTORY.len() * 2
        );
    }

    #[test]
    fn factory_demo_instances_never_share_project_track_or_clip_ids() {
        let Some(factory) = crate::demos::factory_dir() else {
            panic!("factory resources missing");
        };
        for_each_parallel(crate::demos::DEMO_IDS, |id| {
            let root = tempfile::tempdir().unwrap();
            assert!(
                factory.join("demos").join(id).join("demo.json").is_file(),
                "factory demo {id} is listed but has no installed manifest"
            );
            let first = create_project_from_template(
                root.path(),
                &format!("factory:{id}"),
                &root.path().join(format!("{id}-a")),
                "test",
            )
            .unwrap_or_else(|error| panic!("{id}: {error}"));
            let second = create_project_from_template(
                root.path(),
                &format!("factory:{id}"),
                &root.path().join(format!("{id}-b")),
                "test",
            )
            .unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_ne!(
                first.meta().project_id(),
                second.meta().project_id(),
                "{id}"
            );
            let ids = |project: &Project| {
                let tracks = project
                    .tracks()
                    .iter()
                    .map(|track| track.id().as_uuid())
                    .collect::<std::collections::HashSet<_>>();
                let clips = project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.clips())
                    .map(|clip| clip.id.as_uuid())
                    .collect::<std::collections::HashSet<_>>();
                (tracks, clips)
            };
            let (first_tracks, first_clips) = ids(&first);
            let (second_tracks, second_clips) = ids(&second);
            assert!(!first_tracks.is_empty(), "{id} has no tracks");
            assert_eq!(
                first_tracks.intersection(&second_tracks).count(),
                0,
                "{id} track ids reused"
            );
            assert_eq!(
                first_clips.intersection(&second_clips).count(),
                0,
                "{id} clip ids reused"
            );
        });
    }

    #[test]
    fn python_exported_clip_commands_restore_a_persisted_clip_through_command_bus() {
        use std::io::Write;
        use std::process::{Command as ProcessCommand, Stdio};

        use float_core::{
            AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
            ClipPlacement, Db, DurationValue, Fade, FadeCurve, MediaAsset, MediaId,
            MediaStorageMode, SampleTime, StretchMode, TICKS_PER_QUARTER, Track, TrackMixState,
        };

        let rate = 48_000;
        let track_id = TrackId::from_uuid(Uuid::new_v4());
        let clip_id = ClipId::from_uuid(Uuid::new_v4());
        let media_id = MediaId::from_uuid(Uuid::new_v4());
        let media = MediaAsset::new(
            media_id,
            None,
            "media/source.wav",
            blake3::hash(b"demo exporter clip fixture")
                .to_hex()
                .to_string(),
            MediaStorageMode::ProxyOnlyRecovered,
        );
        let mut content = AudioClipContent::new(
            media_id,
            SampleTime::ZERO,
            i64::from(rate) * 4,
            StretchMode::None,
        )
        .unwrap();
        content.pitch_semitones = 3.5;
        content.looped = true;
        let mut clip = Clip::new(
            clip_id,
            ClipPlacement::Musical {
                start: BeatTick::new(TICKS_PER_QUARTER).unwrap(),
            },
            ClipExtent::Musical {
                len: BeatTick::new(TICKS_PER_QUARTER * 4).unwrap(),
            },
            ClipContent::Audio(content),
            ClipFades {
                fade_in: Some(
                    Fade::new(
                        DurationValue::Musical(BeatTick::new(TICKS_PER_QUARTER / 4).unwrap()),
                        FadeCurve::Linear,
                    )
                    .unwrap(),
                ),
                fade_out: Some(
                    Fade::new(
                        DurationValue::Musical(BeatTick::new(TICKS_PER_QUARTER / 2).unwrap()),
                        FadeCurve::EqualPower,
                    )
                    .unwrap(),
                ),
            },
            Db::new(-3.25).unwrap(),
        )
        .unwrap();
        clip.muted = true;
        clip.color = Some("#ab12ef".into());
        clip.reversed = true;

        let meta = || {
            ProjectMeta::new(
                float_persist::SCHEMA_VERSION,
                ProjectId::from_uuid(Uuid::new_v4()),
                rate,
                TempoMap::constant(rate, 123.0).unwrap(),
                TimeSignature::new(7, 8).unwrap(),
            )
            .unwrap()
        };
        let source_track = Track::with_clips(
            track_id,
            TrackKind::Audio,
            "Serialized fixture",
            vec![clip.clone()],
            TrackMixState::default(),
        );
        let source_project = Project::new(
            meta(),
            vec![source_track],
            MixerState::default(),
            vec![media.clone()],
        )
        .unwrap();
        let project_json = float_persist::serialize_project_json(
            &source_project,
            float_core::ProjectRevision::ZERO,
            "test",
        )
        .unwrap();
        let project_json: serde_json::Value = serde_json::from_slice(&project_json).unwrap();
        let persisted_clip = project_json["tracks"][0]["clips"][0].clone();
        assert!(
            !persisted_clip.is_null(),
            "expected project.json clip serde"
        );

        // Exercise the production Python conversion on a clip extracted from the
        // real project persistence envelope, rather than a hand-written mock.
        let script_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/demos");
        // Windowsには`python3`コマンドがないため、標準の`python`を使う。
        let python = if cfg!(windows) { "python" } else { "python3" };
        let mut child = ProcessCommand::new(python)
            .current_dir(script_dir)
            .args([
                "-c",
                "import json,sys; from export_manifest import clip_commands; print(json.dumps(clip_commands(sys.argv[1], json.load(sys.stdin))))",
                &track_id.as_uuid().to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("Python 3 is required by the repository CI");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&persisted_clip).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "export_manifest.py failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let command_values: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).unwrap();
        let commands = command_values
            .into_iter()
            .map(|value| serde_json::from_value::<Command>(value).unwrap())
            .collect();

        let target_project = Project::new(
            meta(),
            vec![Track::new(track_id, TrackKind::Audio, "Serialized fixture")],
            MixerState::default(),
            vec![media],
        )
        .unwrap();
        let mut bus = CommandBus::new(target_project);
        bus.apply_batch(
            Batch::new("Apply Python-exported clip", commands),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 128),
            ),
        )
        .unwrap();
        let restored = &bus.project().tracks()[0].clips()[0];
        assert_eq!(restored, &clip);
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
