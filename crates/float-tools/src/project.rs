//! v3 §6.3 standalone Phase 0 project loading and Service construction.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{
    CommandBus, MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, TimeSignature,
};
use float_engine::{EngineService, EngineServiceThread, RtProcessor};
use float_persist::{CurrentFailureReason, LoadDecision, LoadedProject, RecoveryReason};
use thiserror::Error;
use uuid::Uuid;

/// How the standalone server selected its initial project state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectOpenDecision {
    /// A new empty project was created and saved.
    Created,
    /// The committed current project was loaded.
    LoadedCurrent,
    /// The validated one-generation backup was loaded explicitly.
    LoadedBackup,
    /// Current state gained an explicit Master in memory; it must be saved by the user.
    LoadedCurrentInitialized,
}

/// Caller-visible plan used to avoid silent backup or recovery selection.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectOpenPlan {
    /// No persisted state exists and a new project may be created.
    CreateNew,
    /// The committed current generation validated.
    LoadCurrent(LoadedProject),
    /// The current generation failed and a validated backup is available.
    LoadBackup {
        /// Validated backup candidate.
        loaded: LoadedProject,
        /// Reason the current generation was rejected.
        reason: CurrentFailureReason,
    },
    /// No candidate can be selected without recovery work.
    EnterRecovery {
        /// Structured recovery reason.
        reason: RecoveryReason,
    },
}

/// Failures while opening a standalone MCP project.
#[derive(Debug, Error)]
pub enum ProjectOpenError {
    /// Persistence entered recovery instead of silently selecting state.
    #[error("project requires recovery: {0}")]
    Recovery(String),
    /// A selected media proxy could not be loaded.
    #[error("failed to load media proxy {path}: {source}")]
    Media {
        /// Project-relative or absolute proxy path.
        path: PathBuf,
        /// Media decode or I/O failure.
        #[source]
        source: float_media::MediaError,
    },
    /// A new project model could not be constructed.
    #[error("failed to create a new project: {0}")]
    Project(#[from] float_core::ProjectError),
    /// A new project time model could not be constructed.
    #[error("failed to create a new project timeline: {0}")]
    Time(#[from] float_core::TimeModelError),
    /// Initial save failed.
    #[error("failed to save a new project: {0}")]
    Save(#[from] float_persist::SaveError),
    /// Engine construction or Service thread startup failed.
    #[error("failed to start Float DAW Engine Service: {0}")]
    Engine(#[from] float_engine::EngineServiceError),
    /// Dedicated Service thread startup failed.
    #[error("failed to start Float DAW Service thread: {0}")]
    Thread(#[from] float_engine::EngineServiceThreadError),
}

/// Opens or creates a directory-form `.floatproj` for the standalone stdio server.
pub fn open_project_service(
    project_dir: impl AsRef<Path>,
    app_version: &str,
) -> Result<(Arc<EngineServiceThread>, RtProcessor, ProjectOpenDecision), ProjectOpenError> {
    let project_dir = project_dir.as_ref();
    let plan = plan_project_open(project_dir);
    open_project_service_from_plan(project_dir, app_version, plan)
}

/// Inspects persisted state without silently accepting a backup or recovery candidate.
pub fn plan_project_open(project_dir: impl AsRef<Path>) -> ProjectOpenPlan {
    let project_dir = project_dir.as_ref();
    let has_persisted_state = project_dir.join("project.json").exists()
        || project_dir.join("manifests/current.json").exists()
        || project_dir.join("project.json.bak").exists();
    if !has_persisted_state {
        return ProjectOpenPlan::CreateNew;
    }
    let outcome = float_persist::load_project(project_dir);
    match outcome.decision().clone() {
        LoadDecision::UseCurrent => ProjectOpenPlan::LoadCurrent(
            outcome
                .into_loaded()
                .expect("UseCurrent must include a validated project"),
        ),
        LoadDecision::UseProjectBak { reason } => ProjectOpenPlan::LoadBackup {
            loaded: outcome
                .into_loaded()
                .expect("UseProjectBak must include a validated project"),
            reason,
        },
        LoadDecision::EnterRecovery { reason } => ProjectOpenPlan::EnterRecovery { reason },
    }
}

/// Opens the exact caller-approved plan and starts the Engine Service thread.
pub fn open_project_service_from_plan(
    project_dir: impl AsRef<Path>,
    app_version: &str,
    plan: ProjectOpenPlan,
) -> Result<(Arc<EngineServiceThread>, RtProcessor, ProjectOpenDecision), ProjectOpenError> {
    open_project_service_with_plugin_exclusions(project_dir, app_version, plan, Vec::new())
}

/// Opens an approved project with app-level plugin exclusions applied before loading code.
pub fn open_project_service_with_plugin_exclusions(
    project_dir: impl AsRef<Path>,
    app_version: &str,
    plan: ProjectOpenPlan,
    disabled_plugins: Vec<String>,
) -> Result<(Arc<EngineServiceThread>, RtProcessor, ProjectOpenDecision), ProjectOpenError> {
    open_project_service_with_profile(project_dir, app_version, plan, disabled_plugins, false)
}

/// Opens an approved project with the semantic music-making engine; errors never fall back.
pub fn open_music_making_project_service_with_plugin_exclusions(
    project_dir: impl AsRef<Path>,
    app_version: &str,
    plan: ProjectOpenPlan,
    disabled_plugins: Vec<String>,
) -> Result<(Arc<EngineServiceThread>, RtProcessor, ProjectOpenDecision), ProjectOpenError> {
    open_project_service_with_profile(project_dir, app_version, plan, disabled_plugins, true)
}

fn open_project_service_with_profile(
    project_dir: impl AsRef<Path>,
    app_version: &str,
    plan: ProjectOpenPlan,
    disabled_plugins: Vec<String>,
    music_making: bool,
) -> Result<(Arc<EngineServiceThread>, RtProcessor, ProjectOpenDecision), ProjectOpenError> {
    let project_dir = project_dir.as_ref();
    let (project, revision, mut decision) = match plan {
        ProjectOpenPlan::CreateNew => {
            let project = new_project(music_making)?;
            (project, ProjectRevision::ZERO, ProjectOpenDecision::Created)
        }
        ProjectOpenPlan::LoadCurrent(loaded) => (
            loaded.project().clone(),
            loaded.revision(),
            ProjectOpenDecision::LoadedCurrent,
        ),
        ProjectOpenPlan::LoadBackup { loaded, .. } => (
            loaded.project().clone(),
            loaded.revision(),
            ProjectOpenDecision::LoadedBackup,
        ),
        ProjectOpenPlan::EnterRecovery { reason } => {
            return Err(ProjectOpenError::Recovery(format!("{reason:?}")));
        }
    };

    // Initialization is detached from persisted state and the CommandBus. Unsupported
    // processors/automation still reach the strict compiler unchanged and fail closed.
    let project = if music_making && project.mixer().master_track().is_none() {
        if decision == ProjectOpenDecision::LoadedCurrent {
            decision = ProjectOpenDecision::LoadedCurrentInitialized;
        }
        initialize_music_master(&project)?
    } else {
        project
    };

    let instrument_media: HashSet<_> = project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .flat_map(|effect| effect.media_slots())
        .flatten()
        .copied()
        .collect();
    let mut playback_media = HashMap::new();
    let mut peak_pyramids = HashMap::new();
    let sample_rate = project.meta().sample_rate();
    for asset in project.pool() {
        // v3 §10.2 Phase 1: a missing proxy no longer blocks the open; the silent
        // placeholder keeps the timeline playable while the resolver UI handles it.
        let buffer = if instrument_media.contains(&asset.id()) {
            // Instrument sample slots require resident buffers. The shared loader validates
            // and recovers rate-mismatched proxies first; valid streaming f32 proxies are then
            // copied off the audio thread as the established instrument loading path did.
            float_media::load_playback_buffer(project_dir, asset, 2, 1, sample_rate).and_then(
                |loaded| {
                    float_media::MediaBuffer::new(
                        Arc::<[f32]>::from(loaded.samples().to_vec()),
                        loaded.channels(),
                        loaded.sample_rate(),
                    )
                },
            )
        } else {
            float_media::load_playback_buffer(project_dir, asset, 2, 1, sample_rate)
        }
        .map_err(|source| ProjectOpenError::Media {
            path: project_dir.join(asset.proxy_ref()),
            source,
        })?;
        let cache = float_media::peaks_cache_path(project_dir, asset.hash(), sample_rate);
        let peaks =
            float_media::load_or_rebuild_peak_pyramid(&cache, &buffer).map_err(|source| {
                ProjectOpenError::Media {
                    path: cache,
                    source,
                }
            })?;
        peak_pyramids.insert(asset.id(), peaks);
        playback_media.insert(asset.id(), buffer);
    }

    let initial_project = (decision == ProjectOpenDecision::Created).then(|| project.clone());
    let bus = CommandBus::with_revision(project, revision);
    let mut service = if music_making {
        EngineService::new_music_making_with_plugin_exclusions(
            bus,
            playback_media,
            256,
            project_dir,
            disabled_plugins,
        )?
    } else {
        EngineService::new_with_plugin_exclusions(
            bus,
            playback_media,
            256,
            project_dir,
            disabled_plugins,
        )?
    };
    for (media_id, peaks) in peak_pyramids {
        service.install_peak_pyramid(media_id, peaks);
    }
    // A failed admission must not save a new project or truncate existing history.
    if let Some(project) = initial_project {
        float_persist::save_project(project_dir, &project, revision, app_version)?;
    }
    let (service, rt) = EngineServiceThread::spawn(service)?;
    // v3 §8.1: repair only after successful engine admission, before returning to callers.
    let _ = float_persist::repair_history_log(project_dir);
    Ok((Arc::new(service), rt, decision))
}

/// Materialize the implicit legacy sum as an explicit unity Master, without editing disk.
/// All existing IDs, metadata/schema, groups, routing, loop and track state are retained.
fn initialize_music_master(project: &Project) -> Result<Project, ProjectOpenError> {
    if project.mixer().master_track().is_some() {
        return Ok(project.clone());
    }
    let mut tracks = project.tracks().to_vec();
    let master = if let Some(track) = tracks
        .iter()
        .find(|track| track.kind() == float_core::TrackKind::Master)
    {
        track.id()
    } else {
        // Stable even across two opens before the first Save. Namespace by project
        // and domain; a collision must never steal an existing track's identity.
        let mut counter = 0_u64;
        let id = loop {
            let mut hash = blake3::Hasher::new();
            hash.update(b"float-daw:implicit-master:v1");
            hash.update(project.meta().project_id().as_uuid().as_bytes());
            hash.update(&counter.to_le_bytes());
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&hash.finalize().as_bytes()[..16]);
            let id = float_core::TrackId::from_uuid(Uuid::from_bytes(bytes));
            if project.track(id).is_none() {
                break id;
            }
            counter += 1;
        };
        tracks.push(float_core::Track::new(
            id,
            float_core::TrackKind::Master,
            "Master",
        ));
        id
    };
    Ok(Project::with_project_state(
        project.meta().clone(),
        tracks,
        MixerState::with_sends(Some(master), project.mixer().sends().to_vec()),
        project.pool().to_vec(),
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        project.loop_region(),
    )?
    .with_track_groups(project.track_groups().to_vec())?
    .with_harmony(project.harmony().clone())?)
}

fn new_project(music_making: bool) -> Result<Project, ProjectOpenError> {
    let sample_rate = 48_000;
    let tempo_map = float_core::TempoMap::constant(sample_rate, 120.0)?;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        sample_rate,
        tempo_map,
        TimeSignature::new(4, 4)?,
    )?;
    let (tracks, mixer) = if music_making {
        let master = float_core::TrackId::from_uuid(Uuid::new_v4());
        (
            vec![float_core::Track::new(
                master,
                float_core::TrackKind::Master,
                "Master",
            )],
            MixerState::new(Some(master)),
        )
    } else {
        (Vec::new(), MixerState::default())
    };
    Ok(Project::new(meta, tracks, mixer, Vec::new())?)
}

#[cfg(test)]
mod new_music_project_tests {
    use super::*;

    #[test]
    fn implicit_master_initialization_is_stable_and_preserves_the_entire_snapshot() {
        let mut old = new_project(false).unwrap();
        let id = float_core::TrackId::from_uuid(Uuid::new_v4());
        let mut effect = float_core::EffectInstance::placeholder(
            float_core::InstanceId::from_uuid(Uuid::new_v4()),
        );
        effect.set_param("retained_parameter".into(), 0.25);
        old.tracks_mut().push(
            float_core::Track::from_parts(
                id,
                float_core::TrackKind::Audio,
                "Existing",
                vec![],
                vec![effect],
                vec![float_core::AutomationLane::placeholder(
                    float_core::AutomationLaneId::from_uuid(Uuid::new_v4()),
                )],
                float_core::TrackMixState {
                    mute: true,
                    ..Default::default()
                },
            )
            .with_pitch_bend_range(12)
            .unwrap(),
        );
        // Track groups require at least two non-Bus/non-Master members.
        let second = float_core::TrackId::from_uuid(Uuid::new_v4());
        old.tracks_mut().push(float_core::Track::new(
            second,
            float_core::TrackKind::Audio,
            "Existing second",
        ));
        let bus = float_core::TrackId::from_uuid(Uuid::new_v4());
        old.tracks_mut().push(float_core::Track::new(
            bus,
            float_core::TrackKind::Bus,
            "Group",
        ));
        let old = Project::with_project_state(
            old.meta().clone(),
            old.tracks().to_vec(),
            old.mixer().clone(),
            old.pool().to_vec(),
            old.markers().to_vec(),
            old.creative_intents().to_vec(),
            float_core::LoopRegion::new(true, 120, 960).unwrap(),
        )
        .unwrap()
        .with_track_groups(vec![float_core::TrackOutputGroup {
            bus,
            members: vec![id, second],
            collapsed: true,
        }])
        .unwrap();
        let initialized = initialize_music_master(&old).unwrap();
        assert_eq!(initialize_music_master(&old).unwrap(), initialized);
        assert_eq!(initialize_music_master(&initialized).unwrap(), initialized);
        assert_eq!(initialized.meta(), old.meta());
        assert_eq!(&initialized.tracks()[..old.tracks().len()], old.tracks());
        assert_eq!(initialized.pool(), old.pool());
        assert_eq!(initialized.markers(), old.markers());
        assert_eq!(initialized.creative_intents(), old.creative_intents());
        assert_eq!(initialized.loop_region(), old.loop_region());
        assert_eq!(initialized.track_groups(), old.track_groups());
        assert_eq!(initialized.mixer().sends(), old.mixer().sends());
        assert_eq!(old.mixer().master_track(), None);
    }

    #[test]
    fn unlinked_master_keeps_its_identity_instead_of_being_replaced() {
        let mut old = new_project(false).unwrap();
        let id = float_core::TrackId::from_uuid(Uuid::new_v4());
        old.tracks_mut().push(float_core::Track::new(
            id,
            float_core::TrackKind::Master,
            "Original Master",
        ));
        let initialized = initialize_music_master(&old).unwrap();
        assert_eq!(initialized.tracks(), old.tracks());
        assert_eq!(initialized.mixer().master_track(), Some(id));
    }

    #[test]
    fn music_open_initializes_old_project_without_rewriting_revision_schema_or_disk() {
        let dir = tempfile::tempdir().unwrap();
        let old = new_project(false).unwrap();
        let revision = ProjectRevision::new(17);
        float_persist::save_project(dir.path(), &old, revision, "old").unwrap();
        let bytes = std::fs::read(dir.path().join("project.json")).unwrap();
        let (service, rt, decision) = open_music_making_project_service_with_plugin_exclusions(
            dir.path(),
            "test",
            plan_project_open(dir.path()),
            vec![],
        )
        .unwrap();
        assert_eq!(decision, ProjectOpenDecision::LoadedCurrentInitialized);
        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.revision(), revision);
        assert_eq!(snapshot.project(), &initialize_music_master(&old).unwrap());
        assert_eq!(
            std::fs::read(dir.path().join("project.json")).unwrap(),
            bytes
        );
        drop(rt);
        drop(service);
    }

    #[test]
    fn music_open_with_missing_processor_degrades_without_saving_a_filtered_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut old = new_project(false).unwrap();
        // Missing external processors must never be removed to obtain a playable graph.
        old.tracks_mut().push(float_core::Track::from_parts(
            float_core::TrackId::from_uuid(Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "Retained missing processor",
            vec![],
            vec![float_core::EffectInstance::new(
                float_core::InstanceId::from_uuid(Uuid::new_v4()),
                float_core::PluginId {
                    backend: float_core::PluginBackendKind::Au,
                    id: "float.test.unavailable.application-admission".into(),
                },
                "retained-slot",
                0,
            )],
            vec![float_core::AutomationLane::placeholder(
                float_core::AutomationLaneId::from_uuid(Uuid::new_v4()),
            )],
            Default::default(),
        ));
        float_persist::save_project(dir.path(), &old, ProjectRevision::ZERO, "old").unwrap();
        let bytes = std::fs::read(dir.path().join("project.json")).unwrap();
        let history = b"unrepaired history suffix\n";
        std::fs::write(dir.path().join("history.jsonl"), history).unwrap();
        // Like Legacy, Music opens the song with the unavailable processor as a
        // warned passthrough; the processor stays in the project unchanged.
        let (service, _rt, _) = open_music_making_project_service_with_plugin_exclusions(
            dir.path(),
            "test",
            plan_project_open(dir.path()),
            vec![],
        )
        .expect("Music must open a song whose external processor is unavailable");
        let snapshot = service.snapshot().unwrap();
        assert!(snapshot.project().tracks().iter().any(|track| {
            track.chain().iter().any(|effect| {
                effect.plugin_id().id == "float.test.unavailable.application-admission"
            })
        }));
        drop(service);
        // The processor is never filtered out of the persisted song. (A successful
        // open repairs an unparsable history suffix exactly as Legacy does.)
        assert_eq!(
            std::fs::read(dir.path().join("project.json")).unwrap(),
            bytes
        );
    }

    #[test]
    fn public_music_factory_creates_openable_new_song_with_master() {
        let dir = tempfile::tempdir().unwrap();
        let (service, _rt, decision) = open_music_making_project_service_with_plugin_exclusions(
            dir.path(),
            "test",
            ProjectOpenPlan::CreateNew,
            vec![],
        )
        .unwrap();
        assert_eq!(decision, ProjectOpenDecision::Created);
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let project = loaded.project();
        let master = project.mixer().master_track().expect("new song has master");
        assert_eq!(project.tracks().len(), 1);
        assert_eq!(project.tracks()[0].id(), master);
        assert_eq!(project.tracks()[0].kind(), float_core::TrackKind::Master);
        drop(service);
    }
}
