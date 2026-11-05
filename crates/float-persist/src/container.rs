//! Single-file `.floatproj` containers (ADR 0107).
//!
//! The editing format stays the directory-form project: every save, autosave, recovery and
//! GC step in this crate operates on a directory. A container is a ZIP file that holds a
//! committed snapshot of that directory so that operating systems without document
//! packages (Windows, Linux) can show and move a project as one file.
//!
//! Opening a container extracts it into an application-owned *working directory*; an
//! explicit save first commits the working directory with the normal save transaction and
//! then repacks it into a temporary sibling file that atomically replaces the container.
//! The working directory survives crashes, so autosave recovery keeps working unchanged.
//!
//! Layout of the working area for one container:
//!
//! ```text
//! <work_root>/<path-hash>/
//! ├── origin.json            # which container + pack id this working copy came from
//! └── <Song.floatproj>/      # the directory-form project that the runtime opens
//! ```

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::platform::{atomic_replace, sync_parent};
use crate::session::{SessionGuard, SessionState, inspect_session};

/// Archive entry identifying a Float DAW project container and its pack generation.
pub const CONTAINER_MARKER: &str = ".floatcontainer.json";
/// File in a working slot recording the container a working copy was extracted from.
const ORIGIN_FILE: &str = "origin.json";
const CONTAINER_FORMAT: &str = "float-project-container";
const CONTAINER_VERSION: u32 = 1;
/// Top-level working-directory entries that belong to one editing session, not the project.
const SESSION_ONLY_ENTRIES: &[&str] = &[
    crate::AUTOSAVE_DIR,
    crate::STAGING_DIR,
    "recovery",
    "cache",
    ".floatdaw",
];

/// Container read/write failure.
#[derive(Debug, Error)]
pub enum ContainerError {
    /// A filesystem step failed.
    #[error("{operation} failed for {path}: {source}")]
    Io {
        /// Step being attempted.
        operation: &'static str,
        /// Path involved in the failed step.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: io::Error,
    },
    /// The archive could not be read or written.
    #[error("project file {path} is not a readable archive: {source}")]
    Archive {
        /// Container path.
        path: PathBuf,
        /// Archive library error.
        #[source]
        source: zip::result::ZipError,
    },
    /// The file is not a Float DAW project container.
    #[error("{0} is not a Float DAW project file")]
    NotAContainer(PathBuf),
    /// An archive entry would escape the working directory or is not a regular file.
    #[error("project file contains an unsafe entry: {0}")]
    UnsafeEntry(String),
    /// Another live session still owns an outdated working copy of this container.
    #[error("{0} is already open in another Float DAW session")]
    InUse(PathBuf),
}

impl ContainerError {
    fn io(operation: &'static str, path: &Path, source: io::Error) -> Self {
        Self::Io {
            operation,
            path: path.to_path_buf(),
            source,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ContainerMarker {
    format: String,
    version: u32,
    pack_id: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WorkOrigin {
    document: PathBuf,
    pack_id: String,
}

/// A container opened into its working directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedContainer {
    /// Directory-form project the runtime opens and saves into.
    pub work_dir: PathBuf,
    /// True when an existing working copy of the same pack was reused (e.g. after a crash),
    /// so session recovery may find autosaves in it.
    pub reused: bool,
}

/// Returns true when `path` is a regular file holding a Float DAW project container.
pub fn is_project_container(path: &Path) -> bool {
    path.is_file() && read_marker(path).is_ok()
}

/// Returns the working directory that [`open_container`] uses for `document`.
///
/// The location depends only on the container path, so a second process (or `floatctl`)
/// resolves the same working copy and its session lock.
pub fn work_dir_for(document: &Path, work_root: &Path) -> PathBuf {
    let name = document
        .file_name()
        .map_or_else(|| "project.floatproj".into(), ToOwned::to_owned);
    slot_dir(document, work_root).join(name)
}

/// Opens `document` into its working directory, extracting it unless an up-to-date working
/// copy already exists.
///
/// An outdated working copy (the container was replaced since it was extracted) is removed
/// when its session closed cleanly, or moved aside when the session ended uncleanly so that
/// unsaved work is never deleted. A working copy still locked by a live session fails with
/// [`ContainerError::InUse`].
pub fn open_container(
    document: &Path,
    work_root: &Path,
) -> Result<OpenedContainer, ContainerError> {
    let marker = read_marker(document)?;
    let slot = slot_dir(document, work_root);
    let work_dir = work_dir_for(document, work_root);
    let expected = WorkOrigin {
        document: document.to_path_buf(),
        pack_id: marker.pack_id,
    };
    if work_dir.is_dir() {
        // The slot is keyed by the canonical container path, so only the pack generation
        // decides whether the working copy is current (paths may be spelled differently).
        if read_origin(&slot).is_some_and(|origin| origin.pack_id == expected.pack_id) {
            return Ok(OpenedContainer {
                work_dir,
                reused: true,
            });
        }
        retire_work_dir(&slot, &work_dir)?;
    }
    extract_into(document, &slot, &work_dir)?;
    write_origin(&slot, &expected)?;
    Ok(OpenedContainer {
        work_dir,
        reused: false,
    })
}

/// Prepares an empty working directory for a new project that will be packed to `document`.
pub fn create_container_work_dir(
    document: &Path,
    work_root: &Path,
) -> Result<PathBuf, ContainerError> {
    let slot = slot_dir(document, work_root);
    let work_dir = work_dir_for(document, work_root);
    if work_dir.exists() {
        retire_work_dir(&slot, &work_dir)?;
    }
    fs::create_dir_all(&work_dir)
        .map_err(|error| ContainerError::io("create working directory", &work_dir, error))?;
    // No pack exists yet; the first pack records its generation here.
    write_origin(
        &slot,
        &WorkOrigin {
            document: document.to_path_buf(),
            pack_id: String::new(),
        },
    )?;
    Ok(work_dir)
}

/// Packs the committed project in `work_dir` into `document`, replacing it atomically.
///
/// Session-only state (autosave generations, staging, session lock, caches) is not packed.
/// The caller must hold off other saves into `work_dir` while this runs.
///
/// A directory-sync or working-origin update error can be returned after `document` has
/// already been replaced; an error does not imply that the previous container remains.
pub fn pack_container(work_dir: &Path, document: &Path) -> Result<(), ContainerError> {
    pack_container_with(work_dir, document, atomic_replace)
}

/// Packs a committed project into a new container without replacing any existing entry.
///
/// The complete archive is synced in a temporary sibling before atomic hard-link
/// publication. Existing files, directories and symlinks (including dangling ones) cause
/// failure, even if they appear during packing. Filesystems without hard-link support
/// fail closed; there is no check-then-rename fallback. Session-only state is excluded,
/// and the caller must hold off other saves into `work_dir` while this runs.
///
/// Successful hard-link publication commits the new container. Cleanup of its temporary
/// sibling is best effort and cannot turn publication into an error. As with
/// [`pack_container`], a later directory-sync or working-origin update can still return an
/// error with `document` already published; callers must not assume an error means the
/// destination is absent or remove it to roll back.
pub fn pack_new_container(work_dir: &Path, document: &Path) -> Result<(), ContainerError> {
    pack_container_with(work_dir, document, publish_new_archive)
}

fn publish_new_archive(temporary: &Path, document: &Path) -> io::Result<()> {
    publish_new_archive_with_cleanup(temporary, document, |path| fs::remove_file(path))
}

fn publish_new_archive_with_cleanup(
    temporary: &Path,
    document: &Path,
    cleanup: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    fs::hard_link(temporary, document)?;
    // The hard link commits publication. Removing the temporary name is best effort:
    // failure leaves a second link to the complete archive, not a failed creation.
    // Never roll back by removing `document`, which another process may already use.
    let _ = cleanup(temporary);
    Ok(())
}

fn pack_container_with(
    work_dir: &Path,
    document: &Path,
    publish: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<(), ContainerError> {
    let pack_id = uuid::Uuid::new_v4().to_string();
    let file_name = document
        .file_name()
        .ok_or_else(|| ContainerError::NotAContainer(document.to_path_buf()))?
        .to_string_lossy()
        .into_owned();
    let temporary = document.with_file_name(format!(".{file_name}.{pack_id}.tmp"));
    let result = write_archive(work_dir, &temporary, &pack_id).and_then(|()| {
        publish(&temporary, document)
            .map_err(|error| ContainerError::io("publish project file", document, error))?;
        sync_parent(document)
            .map_err(|error| ContainerError::io("sync project file directory", document, error))
    });
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    // Only a working copy (a slot with an origin record) tracks its pack generation;
    // packing any other project directory has no side effects beyond `document`.
    if let Some(slot) = work_dir
        .parent()
        .filter(|slot| slot.join(ORIGIN_FILE).is_file())
    {
        write_origin(
            slot,
            &WorkOrigin {
                document: document.to_path_buf(),
                pack_id,
            },
        )?;
    }
    Ok(())
}

/// Removes a working copy after its session closed with everything packed.
///
/// Best effort: a leftover copy is harmless and is reused or retired on the next open.
/// Copies set aside from earlier crashed sessions are kept.
pub fn discard_work_dir(work_dir: &Path) {
    if fs::remove_dir_all(work_dir).is_err() {
        return;
    }
    if let Some(slot) = work_dir.parent() {
        let _ = fs::remove_file(slot.join(ORIGIN_FILE));
        // Succeeds only when nothing else (e.g. an orphaned copy) remains.
        let _ = fs::remove_dir(slot);
    }
}

fn slot_dir(document: &Path, work_root: &Path) -> PathBuf {
    let absolute = fs::canonicalize(document)
        .or_else(|_| std::path::absolute(document))
        .unwrap_or_else(|_| document.to_path_buf());
    let key = absolute.to_string_lossy();
    // NTFS paths are case-insensitive; one container must map to one working copy.
    #[cfg(windows)]
    let key = key.to_lowercase();
    let hash = blake3::hash(key.as_bytes()).to_hex();
    work_root.join(&hash.as_str()[..16])
}

fn read_marker(document: &Path) -> Result<ContainerMarker, ContainerError> {
    let file = File::open(document)
        .map_err(|error| ContainerError::io("open project file", document, error))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|_| ContainerError::NotAContainer(document.to_path_buf()))?;
    let mut bytes = Vec::new();
    archive
        .by_name(CONTAINER_MARKER)
        .map_err(|_| ContainerError::NotAContainer(document.to_path_buf()))?
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|error| ContainerError::io("read project file marker", document, error))?;
    let marker: ContainerMarker = serde_json::from_slice(&bytes)
        .map_err(|_| ContainerError::NotAContainer(document.to_path_buf()))?;
    if marker.format != CONTAINER_FORMAT || marker.version != CONTAINER_VERSION {
        return Err(ContainerError::NotAContainer(document.to_path_buf()));
    }
    Ok(marker)
}

fn read_origin(slot: &Path) -> Option<WorkOrigin> {
    serde_json::from_slice(&fs::read(slot.join(ORIGIN_FILE)).ok()?).ok()
}

fn write_origin(slot: &Path, origin: &WorkOrigin) -> Result<(), ContainerError> {
    let path = slot.join(ORIGIN_FILE);
    let temporary = slot.join(format!("{ORIGIN_FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(origin).map_err(|error| {
        ContainerError::io("encode working copy origin", &path, io::Error::other(error))
    })?;
    write_synced(&temporary, &bytes)
        .and_then(|()| atomic_replace(&temporary, &path))
        .map_err(|error| ContainerError::io("write working copy origin", &path, error))
}

/// Gets an outdated working copy out of the way without losing unsaved work.
fn retire_work_dir(slot: &Path, work_dir: &Path) -> Result<(), ContainerError> {
    if inspect_session(work_dir) == SessionState::Clean {
        return fs::remove_dir_all(work_dir)
            .map_err(|error| ContainerError::io("remove outdated working copy", work_dir, error));
    }
    // Unclean: either a crashed session (keep its autosaves) or a live one (refuse).
    match SessionGuard::acquire(work_dir, 0) {
        Ok((guard, _)) => drop(guard),
        Err(_) => return Err(ContainerError::InUse(work_dir.to_path_buf())),
    }
    let aside = slot.join(format!("orphaned-{}", uuid::Uuid::new_v4()));
    fs::rename(work_dir, &aside)
        .map_err(|error| ContainerError::io("set aside outdated working copy", work_dir, error))
}

fn extract_into(document: &Path, slot: &Path, work_dir: &Path) -> Result<(), ContainerError> {
    let staging = slot.join(format!(".extract-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        fs::create_dir_all(&staging)
            .map_err(|error| ContainerError::io("create working directory", &staging, error))?;
        let file = File::open(document)
            .map_err(|error| ContainerError::io("open project file", document, error))?;
        let mut archive =
            ZipArchive::new(BufReader::new(file)).map_err(|source| ContainerError::Archive {
                path: document.to_path_buf(),
                source,
            })?;
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|source| ContainerError::Archive {
                    path: document.to_path_buf(),
                    source,
                })?;
            if entry.name() == CONTAINER_MARKER {
                continue;
            }
            let relative = entry
                .enclosed_name()
                .ok_or_else(|| ContainerError::UnsafeEntry(entry.name().to_owned()))?;
            if entry.is_symlink() {
                return Err(ContainerError::UnsafeEntry(entry.name().to_owned()));
            }
            let target = staging.join(&relative);
            if entry.is_dir() {
                fs::create_dir_all(&target)
                    .map_err(|error| ContainerError::io("create directory", &target, error))?;
                continue;
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| ContainerError::io("create directory", parent, error))?;
            }
            let mut output = File::create(&target)
                .map_err(|error| ContainerError::io("extract file", &target, error))?;
            io::copy(&mut entry, &mut output)
                .and_then(|_| output.sync_all())
                .map_err(|error| ContainerError::io("extract file", &target, error))?;
        }
        if !staging.join(crate::PROJECT_JSON).is_file()
            && !staging
                .join(crate::MANIFESTS_DIR)
                .join(crate::CURRENT_MANIFEST)
                .is_file()
        {
            return Err(ContainerError::NotAContainer(document.to_path_buf()));
        }
        fs::rename(&staging, work_dir)
            .map_err(|error| ContainerError::io("install working directory", work_dir, error))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn write_archive(work_dir: &Path, destination: &Path, pack_id: &str) -> Result<(), ContainerError> {
    let file = File::create(destination)
        .map_err(|error| ContainerError::io("create project file", destination, error))?;
    let archive_error = |source| ContainerError::Archive {
        path: destination.to_path_buf(),
        source,
    };
    let mut writer = ZipWriter::new(BufWriter::new(file));
    let marker = serde_json::to_vec(&ContainerMarker {
        format: CONTAINER_FORMAT.to_owned(),
        version: CONTAINER_VERSION,
        pack_id: pack_id.to_owned(),
    })
    .map_err(|error| ContainerError::io("encode marker", destination, io::Error::other(error)))?;
    writer
        .start_file(
            CONTAINER_MARKER,
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
        )
        .map_err(archive_error)?;
    writer
        .write_all(&marker)
        .map_err(|error| ContainerError::io("write marker", destination, error))?;

    let mut files = Vec::new();
    collect_files(work_dir, Path::new(""), &mut files)?;
    for relative in files {
        let source = work_dir.join(&relative);
        let length = fs::metadata(&source)
            .map_err(|error| ContainerError::io("read project entry", &source, error))?
            .len();
        let name = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        // Audio media is already dense; only the small JSON documents are worth deflating.
        let method = if name.ends_with(".json") || name.ends_with(".jsonl") {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        };
        writer
            .start_file(
                name,
                SimpleFileOptions::default()
                    .compression_method(method)
                    .large_file(length >= u64::from(u32::MAX)),
            )
            .map_err(archive_error)?;
        let mut input = File::open(&source)
            .map_err(|error| ContainerError::io("read project entry", &source, error))?;
        io::copy(&mut input, &mut writer)
            .map_err(|error| ContainerError::io("pack project entry", &source, error))?;
    }
    let buffered = writer.finish().map_err(archive_error)?;
    let file = buffered.into_inner().map_err(|error| {
        ContainerError::io("flush project file", destination, error.into_error())
    })?;
    file.sync_all()
        .map_err(|error| ContainerError::io("sync project file", destination, error))
}

/// Collects project files under `dir` in a stable order, skipping session-only state.
fn collect_files(
    root: &Path,
    relative: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), ContainerError> {
    let dir = root.join(relative);
    let mut entries = fs::read_dir(&dir)
        .map_err(|error| ContainerError::io("list project directory", &dir, error))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ContainerError::io("list project directory", &dir, error))?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if relative.as_os_str().is_empty() && SESSION_ONLY_ENTRIES.contains(&name_text.as_ref()) {
            continue;
        }
        if name_text.ends_with(".tmp") {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|error| ContainerError::io("inspect project entry", &entry.path(), error))?;
        let child = relative.join(&name);
        if file_type.is_dir() {
            collect_files(root, &child, out)?;
        } else if file_type.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_dir(root: &Path) -> PathBuf {
        let dir = root.join("source.floatproj");
        fs::create_dir_all(dir.join("manifests")).unwrap();
        fs::create_dir_all(dir.join("media/original")).unwrap();
        fs::create_dir_all(dir.join(crate::AUTOSAVE_DIR)).unwrap();
        fs::create_dir_all(dir.join("recovery")).unwrap();
        fs::write(dir.join("project.json"), b"{\"p\":1}").unwrap();
        fs::write(dir.join("manifests/current.json"), b"{\"m\":1}").unwrap();
        fs::write(dir.join("media/original/a.wav"), vec![7_u8; 4096]).unwrap();
        fs::write(dir.join("autosave/1.json"), b"session").unwrap();
        fs::write(dir.join("recovery/session.lock"), b"lock").unwrap();
        fs::write(dir.join("project.json.tmp"), b"partial").unwrap();
        dir
    }

    #[test]
    fn new_pack_preserves_existing_target() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        fs::write(&document, b"existing project").unwrap();

        let result = pack_new_container(&source, &document);
        assert!(
            result.is_err(),
            "new publication must not replace an existing target"
        );
        assert_eq!(fs::read(&document).unwrap(), b"existing project");
        assert_no_temporary_archives(temp.path());
    }

    #[test]
    fn new_pack_round_trips_and_updates_working_origin() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let document = root.join("New.floatproj");
        let work_root = root.join("work");
        let work = create_container_work_dir(&document, &work_root).unwrap();
        fs::write(work.join("project.json"), b"new project").unwrap();
        pack_new_container(&work, &document).unwrap();
        assert!(open_container(&document, &work_root).unwrap().reused);
        let other = open_container(&document, &temp.path().join("other")).unwrap();
        assert_eq!(
            fs::read(other.work_dir.join("project.json")).unwrap(),
            b"new project"
        );
        assert_no_temporary_archives(temp.path());
    }

    #[test]
    fn new_pack_succeeds_when_temporary_link_cleanup_fails() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let document = root.join("New.floatproj");
        let work_root = root.join("work");
        let work = create_container_work_dir(&document, &work_root).unwrap();
        fs::write(work.join("project.json"), b"new project").unwrap();
        let mut leftover = None;
        let result = pack_container_with(&work, &document, |temporary, target| {
            publish_new_archive_with_cleanup(temporary, target, |path| {
                assert_eq!(path, temporary);
                assert!(is_project_container(target));
                leftover = Some(path.to_path_buf());
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            })
        });
        assert!(result.is_ok(), "publication already committed: {result:?}");
        let leftover = leftover.expect("cleanup must be attempted");
        let published = fs::read(&document).unwrap();
        assert_eq!(fs::read(&leftover).unwrap(), published);
        assert!(open_container(&document, &work_root).unwrap().reused);
        let other = open_container(&document, &root.join("other")).unwrap();
        assert_eq!(
            fs::read(other.work_dir.join("project.json")).unwrap(),
            b"new project"
        );
        assert!(pack_new_container(&work, &document).is_err());
        assert_eq!(fs::read(&document).unwrap(), published);
        fs::remove_file(leftover).unwrap();
        assert_eq!(fs::read(&document).unwrap(), published);
        assert_no_temporary_archives(&root);
    }

    #[test]
    fn failed_publication_does_not_run_post_commit_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let temporary = temp.path().join("archive.tmp");
        let document = temp.path().join("Song.floatproj");
        fs::write(&temporary, b"complete archive").unwrap();
        fs::write(&document, b"existing project").unwrap();
        let result = publish_new_archive_with_cleanup(&temporary, &document, |_| {
            panic!("cleanup must not run before publication commits")
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&document).unwrap(), b"existing project");
        assert_eq!(fs::read(&temporary).unwrap(), b"complete archive");
    }

    #[test]
    fn origin_update_error_keeps_published_container_for_both_pack_modes() {
        for new in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let document = temp.path().join("Song.floatproj");
            let work = create_container_work_dir(&document, &temp.path().join("work")).unwrap();
            fs::write(work.join("project.json"), b"committed project").unwrap();
            let slot = work.parent().unwrap();
            let previous_origin = fs::read(slot.join(ORIGIN_FILE)).unwrap();
            // A directory at the origin's staging path deterministically rejects its write.
            fs::create_dir(slot.join("origin.json.tmp")).unwrap();
            if !new {
                fs::write(&document, b"previous container").unwrap();
            }
            let result = if new {
                pack_new_container(&work, &document)
            } else {
                pack_container(&work, &document)
            };
            assert!(
                matches!(
                    result,
                    Err(ContainerError::Io {
                        operation: "write working copy origin",
                        ..
                    })
                ),
                "new={new}"
            );
            assert!(is_project_container(&document));
            assert_eq!(fs::read(slot.join(ORIGIN_FILE)).unwrap(), previous_origin);
            let opened = open_container(&document, &temp.path().join("other")).unwrap();
            assert_eq!(
                fs::read(opened.work_dir.join("project.json")).unwrap(),
                b"committed project"
            );
            assert_no_temporary_archives(temp.path());
        }
    }

    #[test]
    fn new_pack_preserves_target_created_after_archive_completion() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        assert!(!document.exists()); // The caller's preflight check succeeds.
        let result = pack_container_with(&source, &document, |temporary, target| {
            assert!(
                is_project_container(temporary),
                "only complete archives may be published"
            );
            fs::write(target, b"concurrent project").unwrap();
            publish_new_archive(temporary, target)
        });
        assert!(matches!(result, Err(ContainerError::Io { source, .. })
            if source.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(fs::read(&document).unwrap(), b"concurrent project");
        assert_no_temporary_archives(temp.path());
    }

    #[cfg(unix)]
    #[test]
    fn new_pack_preserves_existing_and_racing_symlinks() {
        for dangling in [false, true] {
            for racing in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let source = project_dir(temp.path());
                let document = temp.path().join("Song.floatproj");
                let referent = temp.path().join("referent");
                if !dangling {
                    fs::write(&referent, b"symlink referent").unwrap();
                }
                if !racing {
                    std::os::unix::fs::symlink(&referent, &document).unwrap();
                }
                let result = if racing {
                    pack_container_with(&source, &document, |temporary, target| {
                        assert!(is_project_container(temporary));
                        std::os::unix::fs::symlink(&referent, target).unwrap();
                        publish_new_archive(temporary, target)
                    })
                } else {
                    pack_new_container(&source, &document)
                };
                assert!(result.is_err(), "dangling={dangling}, racing={racing}");
                assert_eq!(fs::read_link(&document).unwrap(), referent);
                if dangling {
                    assert!(!referent.exists());
                } else {
                    assert_eq!(fs::read(&referent).unwrap(), b"symlink referent");
                }
                assert_no_temporary_archives(temp.path());
            }
        }
    }

    #[test]
    fn new_pack_cleans_temporary_archive_on_write_failure() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("Song.floatproj");
        fs::write(&document, b"existing project").unwrap();
        assert!(pack_new_container(&temp.path().join("missing-source"), &document).is_err());
        assert_eq!(fs::read(&document).unwrap(), b"existing project");
        assert_no_temporary_archives(temp.path());
    }

    #[test]
    fn new_pack_fails_closed_when_publication_is_unsupported() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        let result = pack_container_with(&source, &document, |temporary, _| {
            assert!(is_project_container(temporary));
            Err(io::Error::from(io::ErrorKind::Unsupported))
        });
        assert!(matches!(result, Err(ContainerError::Io { source, .. })
            if source.kind() == io::ErrorKind::Unsupported));
        assert!(!document.exists());
        assert_no_temporary_archives(temp.path());
    }

    fn assert_no_temporary_archives(dir: &Path) {
        assert!(fs::read_dir(dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
    }

    #[test]
    fn pack_then_open_round_trips_project_files_without_session_state() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        pack_container(&source, &document).unwrap();
        assert!(document.is_file());
        assert!(is_project_container(&document));

        let work_root = temp.path().join("work");
        let opened = open_container(&document, &work_root).unwrap();
        assert!(!opened.reused);
        assert_eq!(opened.work_dir, work_dir_for(&document, &work_root));
        let work = &opened.work_dir;
        assert_eq!(fs::read(work.join("project.json")).unwrap(), b"{\"p\":1}");
        assert_eq!(
            fs::read(work.join("media/original/a.wav")).unwrap(),
            vec![7_u8; 4096]
        );
        assert!(!work.join(crate::AUTOSAVE_DIR).exists());
        assert!(!work.join("recovery").exists());
        assert!(!work.join("project.json.tmp").exists());
        assert!(!work.join(CONTAINER_MARKER).exists());
    }

    #[test]
    fn reopening_the_same_pack_reuses_the_working_copy() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("Song.floatproj");
        pack_container(&project_dir(temp.path()), &document).unwrap();
        let work_root = temp.path().join("work");
        let first = open_container(&document, &work_root).unwrap();
        fs::write(first.work_dir.join("unsaved-marker"), b"x").unwrap();

        let second = open_container(&document, &work_root).unwrap();
        assert!(second.reused);
        assert!(second.work_dir.join("unsaved-marker").exists());
    }

    #[test]
    fn saving_repacks_and_keeps_the_working_copy_current() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("Song.floatproj");
        pack_container(&project_dir(temp.path()), &document).unwrap();
        let work_root = temp.path().join("work");
        let opened = open_container(&document, &work_root).unwrap();
        fs::write(opened.work_dir.join("project.json"), b"{\"p\":2}").unwrap();

        pack_container(&opened.work_dir, &document).unwrap();
        let again = open_container(&document, &work_root).unwrap();
        assert!(
            again.reused,
            "a pack written from the working copy keeps it current"
        );

        // A different machine opening the file sees the saved state.
        let other = open_container(&document, &temp.path().join("other")).unwrap();
        assert_eq!(
            fs::read(other.work_dir.join("project.json")).unwrap(),
            b"{\"p\":2}"
        );
        let leftovers = fs::read_dir(temp.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn replaced_container_retires_a_clean_working_copy() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        pack_container(&source, &document).unwrap();
        let work_root = temp.path().join("work");
        let opened = open_container(&document, &work_root).unwrap();

        fs::write(source.join("project.json"), b"{\"p\":3}").unwrap();
        pack_container(&source, &document).unwrap();
        let reopened = open_container(&document, &work_root).unwrap();
        assert!(!reopened.reused);
        assert_eq!(reopened.work_dir, opened.work_dir);
        assert_eq!(
            fs::read(reopened.work_dir.join("project.json")).unwrap(),
            b"{\"p\":3}"
        );
    }

    #[test]
    fn replaced_container_sets_aside_a_crashed_working_copy() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        let document = temp.path().join("Song.floatproj");
        pack_container(&source, &document).unwrap();
        let work_root = temp.path().join("work");
        let opened = open_container(&document, &work_root).unwrap();
        // Simulate a crashed session: lock left behind without a clean marker.
        let (guard, _) = SessionGuard::acquire(&opened.work_dir, 1).unwrap();
        drop(guard);
        fs::write(opened.work_dir.join("unsaved-marker"), b"x").unwrap();

        fs::write(source.join("project.json"), b"{\"p\":4}").unwrap();
        pack_container(&source, &document).unwrap();
        let reopened = open_container(&document, &work_root).unwrap();
        assert!(!reopened.reused);
        assert!(!reopened.work_dir.join("unsaved-marker").exists());
        let slot = reopened.work_dir.parent().unwrap();
        let aside = fs::read_dir(slot)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.file_name().to_string_lossy().starts_with("orphaned-"))
            .expect("crashed working copy is kept");
        assert!(aside.path().join("unsaved-marker").exists());
    }

    #[test]
    fn plain_and_foreign_files_are_not_containers() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().join("Empty.floatproj");
        fs::write(&empty, b"").unwrap();
        assert!(!is_project_container(&empty));
        assert!(matches!(
            open_container(&empty, &temp.path().join("work")),
            Err(ContainerError::NotAContainer(_))
        ));

        let foreign = temp.path().join("Foreign.floatproj");
        let mut writer = ZipWriter::new(File::create(&foreign).unwrap());
        writer
            .start_file("readme.txt", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"hello").unwrap();
        writer.finish().unwrap();
        assert!(!is_project_container(&foreign));
        assert!(!is_project_container(temp.path()));
    }

    #[test]
    fn traversal_entries_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("Evil.floatproj");
        let mut writer = ZipWriter::new(File::create(&document).unwrap());
        writer
            .start_file(CONTAINER_MARKER, SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(
                &serde_json::to_vec(&ContainerMarker {
                    format: CONTAINER_FORMAT.to_owned(),
                    version: CONTAINER_VERSION,
                    pack_id: "x".to_owned(),
                })
                .unwrap(),
            )
            .unwrap();
        writer
            .start_file("../escape.txt", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"x").unwrap();
        writer.finish().unwrap();

        let result = open_container(&document, &temp.path().join("work"));
        assert!(matches!(result, Err(ContainerError::UnsafeEntry(_))));
        assert!(!temp.path().join("escape.txt").exists());
    }

    #[test]
    fn packing_a_plain_directory_has_no_side_effects() {
        let temp = tempfile::tempdir().unwrap();
        let source = project_dir(temp.path());
        pack_container(&source, &temp.path().join("Song.floatproj")).unwrap();
        assert!(!temp.path().join(ORIGIN_FILE).exists());
    }

    #[test]
    fn discarding_keeps_copies_set_aside_from_crashes() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("Song.floatproj");
        pack_container(&project_dir(temp.path()), &document).unwrap();
        let work_root = temp.path().join("work");
        let opened = open_container(&document, &work_root).unwrap();
        let slot = opened.work_dir.parent().unwrap().to_path_buf();
        fs::create_dir_all(slot.join("orphaned-x")).unwrap();

        discard_work_dir(&opened.work_dir);
        assert!(!opened.work_dir.exists());
        assert!(slot.join("orphaned-x").exists());

        fs::remove_dir_all(slot.join("orphaned-x")).unwrap();
        let reopened = open_container(&document, &work_root).unwrap();
        discard_work_dir(&reopened.work_dir);
        assert!(!slot.exists());
    }

    #[test]
    fn new_project_work_dir_starts_empty() {
        let temp = tempfile::tempdir().unwrap();
        let document = temp.path().join("New.floatproj");
        fs::write(&document, b"").unwrap();
        let work_root = temp.path().join("work");
        let work = create_container_work_dir(&document, &work_root).unwrap();
        assert!(work.is_dir());
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        assert_eq!(work, work_dir_for(&document, &work_root));

        fs::write(work.join("project.json"), b"{}").unwrap();
        pack_container(&work, &document).unwrap();
        let reopened = open_container(&document, &work_root).unwrap();
        assert!(
            reopened.reused,
            "the first pack makes the new working copy current"
        );
    }
}
