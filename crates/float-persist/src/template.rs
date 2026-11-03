//! Self-contained copies for templates and new projects. Never copies session data.

use std::fs;
use std::path::{Component, Path};

use float_core::{MediaAsset, MediaStorageMode, Project, ProjectId, ProjectMeta, ProjectRevision};
use thiserror::Error;

/// Failure to create a self-contained project copy.
#[derive(Debug, Error)]
pub enum TemplateCopyError {
    /// The destination was already present; nothing was replaced.
    #[error("the destination already exists; choose a new project location")]
    DestinationExists,
    /// A required payload is missing or points outside its project.
    #[error("a required project asset is missing or invalid")]
    InvalidAsset,
    /// Copying or reserving the new directory failed.
    #[error("could not copy project files")]
    Io(#[from] std::io::Error),
    /// The copied project could not be persisted.
    #[error("could not save the copied project")]
    Save(#[from] crate::SaveError),
    /// The input snapshot does not form a valid project.
    #[error("the project snapshot is invalid")]
    Project(#[from] float_core::ProjectError),
}

/// Copies one immutable snapshot and only its referenced media/plugin state.
///
/// The caller must capture live plugin state before supplying the snapshot. This
/// creates a fresh project identity/revision and never carries locks, history,
/// automation tokens, caches or unrelated source files into the destination.
/// Existing destinations are rejected, including empty directories and symlinks.
/// Missing originals can use their required proxy; missing proxies fail the copy.
pub fn copy_project_snapshot(
    source_dir: &Path,
    project: &Project,
    destination: &Path,
    app_version: &str,
) -> Result<Project, TemplateCopyError> {
    match fs::create_dir(destination) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(TemplateCopyError::DestinationExists);
        }
        Err(error) => return Err(error.into()),
    }
    let result = copy_into_reserved(source_dir, project, destination, app_version);
    if result.is_err() {
        // Only the directory exclusively created above belongs to this operation.
        let _ = fs::remove_dir_all(destination);
    }
    result
}

fn copy_into_reserved(
    source_dir: &Path,
    project: &Project,
    destination: &Path,
    app_version: &str,
) -> Result<Project, TemplateCopyError> {
    let mut pool = Vec::with_capacity(project.pool().len());
    for asset in project.pool() {
        let proxy = project_payload(source_dir, asset.proxy_ref())?;
        let proxy_ref = format!("media/proxy/{}.wav", asset.id().as_uuid());
        copy_file(&proxy, &destination.join(&proxy_ref))?;
        let original = asset.original_ref().map(|reference| {
            let path = Path::new(reference);
            if path.is_absolute() {
                Ok(path.to_path_buf())
            } else {
                project_payload(source_dir, reference)
            }
        });
        let original_ref = match original {
            Some(Ok(path)) if path.is_file() => {
                let extension = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .filter(|s| s.len() <= 16 && s.chars().all(|c| c.is_ascii_alphanumeric()))
                    .unwrap_or("audio");
                let reference = format!("media/original/{}.{extension}", asset.id().as_uuid());
                copy_file(&path, &destination.join(&reference))?;
                Some(reference)
            }
            _ => None,
        };
        let storage = if original_ref.is_some() {
            MediaStorageMode::CopiedOriginal
        } else {
            MediaStorageMode::ProxyOnlyRecovered
        };
        pool.push(MediaAsset::new(
            asset.id(),
            original_ref,
            proxy_ref,
            asset.hash(),
            storage,
        ));
    }
    for effect in project.tracks().iter().flat_map(|track| track.chain()) {
        if let Some(reference) = effect.state_ref() {
            if reference.hash.len() != 64 || !reference.hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(TemplateCopyError::InvalidAsset);
            }
            let bytes = crate::load_plugin_state(source_dir, reference)?;
            crate::store_plugin_state(destination, &bytes)?;
        }
    }
    let old_meta = project.meta();
    let meta = ProjectMeta::with_meter_map(
        crate::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        old_meta.sample_rate(),
        old_meta.tempo_map().clone(),
        old_meta.meter_map().clone(),
    )?;
    let copied = Project::with_project_state(
        meta,
        project.tracks().to_vec(),
        project.mixer().clone(),
        pool,
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        project.loop_region(),
    )?
    .with_track_groups(project.track_groups().to_vec())?;
    crate::save_project(destination, &copied, ProjectRevision::ZERO, app_version)?;
    Ok(copied)
}

fn project_payload(
    source: &Path,
    reference: &str,
) -> Result<std::path::PathBuf, TemplateCopyError> {
    let relative = Path::new(reference);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(TemplateCopyError::InvalidAsset);
    }
    let root = source.canonicalize()?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|_| TemplateCopyError::InvalidAsset)?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(TemplateCopyError::InvalidAsset);
    }
    Ok(path)
}

fn copy_file(source: &Path, destination: &Path) -> Result<(), TemplateCopyError> {
    if !source.is_file() {
        return Err(TemplateCopyError::InvalidAsset);
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, destination)?;
    // Windows FlushFileBuffers requires write access; a read-only handle is denied.
    fs::OpenOptions::new()
        .write(true)
        .open(destination)?
        .sync_all()?;
    Ok(())
}
