//! One-time removal of data left behind by retired features.
//!
//! The Partner's remembered preferences (`partner_memory.json`) and the Jev
//! routing credential no longer have any reader. The first start after the
//! removal deletes them; a marker file records success so later starts do no
//! work. Failure never blocks startup and is retried on the next start.

use std::path::Path;

/// Settings-directory file that records that the cleanup already succeeded.
pub(crate) const CLEANUP_MARKER: &str = ".retired-partner-memory-jev-v1";
/// The retired Partner preference store.
const PARTNER_MEMORY_FILE: &str = "partner_memory.json";

/// Deletes the retired Partner memory file and the Jev credential once.
///
/// `purge_jev_secret` removes the credential from the Keychain/session store.
/// Every step is attempted even if an earlier one fails. The marker is written
/// only when all steps succeed, so a transient failure is retried at the next
/// start. Returns the failures (without secret values) for the caller to log.
pub(crate) fn retire_partner_memory_and_jev(
    config_dir: &Path,
    purge_jev_secret: impl FnOnce() -> Result<(), String>,
) -> Vec<String> {
    let marker = config_dir.join(CLEANUP_MARKER);
    if marker.exists() {
        return Vec::new();
    }
    let mut failures = Vec::new();
    if let Err(error) = remove_partner_memory_files(config_dir) {
        failures.push(format!("partner memory file: {error}"));
    }
    if let Err(error) = purge_jev_secret() {
        failures.push(format!("Jev credential: {error}"));
    }
    if failures.is_empty()
        && let Err(error) =
            std::fs::create_dir_all(config_dir).and_then(|()| std::fs::write(&marker, b"1\n"))
    {
        failures.push(format!("cleanup marker: {error}"));
    }
    failures
}

fn remove_partner_memory_files(config_dir: &Path) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(config_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut first_error = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // The store itself and the temporary files of its atomic writer
        // (`partner_memory.<uuid>.tmp`).
        let is_store = name == PARTNER_MEMORY_FILE
            || (name.starts_with("partner_memory.") && name.ends_with(".tmp"));
        if !is_store {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => first_error = first_error.or(Some(error)),
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_memory_file_and_jev_key_once_then_writes_marker() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("partner_memory.json"), b"{}").unwrap();
        std::fs::write(dir.path().join("partner_memory.1234.tmp"), b"{}").unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{}").unwrap();
        let mut purged = 0;
        let failures = retire_partner_memory_and_jev(dir.path(), || {
            purged += 1;
            Ok(())
        });
        assert!(failures.is_empty());
        assert_eq!(purged, 1);
        assert!(!dir.path().join("partner_memory.json").exists());
        assert!(!dir.path().join("partner_memory.1234.tmp").exists());
        assert!(
            dir.path().join("settings.json").exists(),
            "unrelated files stay"
        );
        assert!(dir.path().join(CLEANUP_MARKER).exists());

        // A later start does nothing, even if a new file appeared.
        std::fs::write(dir.path().join("partner_memory.json"), b"{}").unwrap();
        let failures = retire_partner_memory_and_jev(dir.path(), || panic!("must not run twice"));
        assert!(failures.is_empty());
        assert!(dir.path().join("partner_memory.json").exists());
    }

    #[test]
    fn failure_is_reported_not_fatal_and_retried_next_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("partner_memory.json"), b"{}").unwrap();
        let failures =
            retire_partner_memory_and_jev(dir.path(), || Err("keychain locked".to_owned()));
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("Jev credential"));
        // The file step still ran, but no marker exists, so the key is retried.
        assert!(!dir.path().join("partner_memory.json").exists());
        assert!(!dir.path().join(CLEANUP_MARKER).exists());
        let failures = retire_partner_memory_and_jev(dir.path(), || Ok(()));
        assert!(failures.is_empty());
        assert!(dir.path().join(CLEANUP_MARKER).exists());
    }

    #[test]
    fn missing_config_dir_is_not_an_error_and_unremovable_entry_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent");
        assert!(retire_partner_memory_and_jev(&missing, || Ok(())).is_empty());

        // A directory named like the store cannot be removed with remove_file.
        let blocked = tempfile::tempdir().unwrap();
        std::fs::create_dir(blocked.path().join("partner_memory.json")).unwrap();
        let failures = retire_partner_memory_and_jev(blocked.path(), || Ok(()));
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("partner memory file"));
        assert!(!blocked.path().join(CLEANUP_MARKER).exists());
    }
}
