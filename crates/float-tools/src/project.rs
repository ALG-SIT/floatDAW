//! v3 §6.3 standalone Phase 0 project loading and Service construction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{
    CommandBus, MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, TimeSignature,
};
use float_engine::{EngineService, EngineServiceThread, RtProcessor};
use float_persist::LoadDecision;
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
    let has_persisted_state = project_dir.join("project.json").exists()
        || project_dir.join("manifests/current.json").exists()
        || project_dir.join("project.json.bak").exists();
    let (project, revision, decision) = if has_persisted_state {
        let outcome = float_persist::load_project(project_dir);
        let decision = match outcome.decision() {
            LoadDecision::UseCurrent => ProjectOpenDecision::LoadedCurrent,
            LoadDecision::UseProjectBak { .. } => ProjectOpenDecision::LoadedBackup,
            LoadDecision::EnterRecovery { reason } => {
                return Err(ProjectOpenError::Recovery(format!("{reason:?}")));
            }
        };
        let loaded = outcome.into_loaded().ok_or_else(|| {
            ProjectOpenError::Recovery("no validated project selected".to_owned())
        })?;
        (loaded.project().clone(), loaded.revision(), decision)
    } else {
        let project = new_project()?;
        float_persist::save_project(project_dir, &project, ProjectRevision::ZERO, app_version)?;
        (project, ProjectRevision::ZERO, ProjectOpenDecision::Created)
    };

    let mut playback_media = HashMap::new();
    for asset in project.pool() {
        let proxy_path = project_dir.join(asset.proxy_ref());
        let buffer = float_media::load_wav_buffer(&proxy_path).map_err(|source| {
            ProjectOpenError::Media {
                path: proxy_path,
                source,
            }
        })?;
        playback_media.insert(asset.id(), buffer);
    }

    let bus = CommandBus::with_revision(project, revision);
    let service = EngineService::new(bus, playback_media, 256)?;
    let (service, rt) = EngineServiceThread::spawn(service)?;
    Ok((Arc::new(service), rt, decision))
}

fn new_project() -> Result<Project, ProjectOpenError> {
    let sample_rate = 48_000;
    let tempo_map = float_core::TempoMap::constant(sample_rate, 120.0)?;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        sample_rate,
        tempo_map,
        TimeSignature::new(4, 4)?,
    )?;
    Ok(Project::new(
        meta,
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )?)
}
