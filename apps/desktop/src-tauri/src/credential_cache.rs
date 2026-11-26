use super::SecretStore;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const BUNDLE: &str = "credentials";

type Read = Result<Option<String>, String>;
type Bundle = HashMap<String, String>;

pub(super) struct CredentialCache<S> {
    raw: S,
    dir: PathBuf,
    cache: Mutex<Snapshot>,
}

#[derive(Default)]
struct Snapshot {
    revision: Option<String>,
    bundle: Option<Result<Bundle, String>>,
    reads: HashMap<String, Option<String>>,
    legacy_read_error: Option<(String, String)>,
}

impl<S: SecretStore> CredentialCache<S> {
    pub(super) fn new(raw: S, dir: PathBuf) -> Self {
        Self {
            raw,
            dir,
            cache: Mutex::default(),
        }
    }

    fn with_snapshot<T>(
        &self,
        f: impl FnOnce(&mut Snapshot, &Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| "Credential cache unavailable")?;
        let lock_error = |_| "Could not lock credential store".to_owned();
        std::fs::create_dir_all(&self.dir).map_err(lock_error)?;
        // Use one stable inode across the GUI and headless processes. No secret
        // is stored in this directory; only the lock and cache revision are.
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join(".credentials.lock"))
            .map_err(lock_error)?;
        file.lock().map_err(lock_error)?;
        let revision_path = self.dir.join(".credentials-revision");
        let revision = match std::fs::read_to_string(&revision_path) {
            Ok(revision) => Some(revision),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err("Could not read credential revision".into()),
        };
        if cache.revision != revision {
            cache.revision = revision;
            cache.reads.clear();
            // Another process writing a credential is not consent to retry a denied read.
            if cache.bundle.as_ref().is_some_and(Result::is_ok) {
                cache.bundle = None;
            }
        }
        f(&mut cache, &revision_path)
    }

    fn bundle<'a>(&self, cache: &'a mut Snapshot) -> Result<&'a Bundle, String> {
        cache
            .bundle
            .get_or_insert_with(|| match self.raw.read_secret(BUNDLE)? {
                Some(json) => {
                    serde_json::from_str(&json).map_err(|_| "Invalid credential bundle".into())
                }
                None => Ok(Bundle::new()),
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn publish_revision(&self, cache: &mut Snapshot, path: &Path) -> Result<(), String> {
        use std::io::Write;
        let err = || "Could not publish credential revision".to_owned();
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| err())?;
        let revision = uuid::Uuid::new_v4().to_string();
        temp.write_all(revision.as_bytes()).map_err(|_| err())?;
        temp.persist(path).map_err(|_| err())?;
        // Publish before touching the keychain, under the same lock. If this
        // process exits mid-write, the next reader still drops its old cache.
        cache.revision = Some(revision);
        Ok(())
    }

    fn save_bundle(&self, cache: &mut Snapshot, path: &Path, bundle: Bundle) -> Result<(), String> {
        let json =
            serde_json::to_string(&bundle).map_err(|_| "Could not encode credential bundle")?;
        self.publish_revision(cache, path)?;
        self.raw.save_secret(BUNDLE, &json)?;
        cache.bundle = Some(Ok(bundle));
        Ok(())
    }

    fn read(&self, key: &str, mode: ReadMode) -> Read {
        self.with_snapshot(|cache, path| {
            match mode {
                ReadMode::Cached => {}
                ReadMode::Retry => {
                    if cache.bundle.as_ref().is_some_and(Result::is_err) {
                        cache.bundle = None;
                    }
                }
                ReadMode::Fresh => {
                    // Preserve refusals on automatic OAuth refresh, but re-read successes.
                    if let Some((_, error)) = &cache.legacy_read_error {
                        return Err(error.clone());
                    }
                    if cache.bundle.as_ref().is_some_and(Result::is_ok) {
                        cache.bundle = None;
                    }
                    cache.reads.remove(key);
                }
            }
            let bundled = self.bundle(cache)?.get(key).cloned();
            let fresh = mode == ReadMode::Fresh;
            let retry_denied = mode == ReadMode::Retry
                && cache
                    .legacy_read_error
                    .as_ref()
                    .is_some_and(|(denied, _)| denied == key);
            if !fresh && !retry_denied && bundled.is_some() {
                return Ok(bundled);
            }
            if let Some(result) = cache.reads.get(key) {
                return Ok(result.clone());
            }
            // A legacy item was refused. Don't walk the remaining old items
            // during a status sweep, even if a sibling process updates the bundle.
            if mode != ReadMode::Retry
                && let Some((_, error)) = &cache.legacy_read_error
            {
                return Err(error.clone());
            }
            let legacy = match self.raw.read_secret(key) {
                Ok(legacy) => legacy,
                Err(error) => {
                    cache.legacy_read_error = Some((key.to_owned(), error.clone()));
                    return Err(error);
                }
            };
            if mode == ReadMode::Retry {
                cache.legacy_read_error = None;
            }
            let Some(secret) = legacy else {
                if bundled.is_none() {
                    cache.reads.insert(key.to_owned(), None);
                }
                return Ok(bundled);
            };

            // An older app can publish a new OAuth manifest without touching our
            // bundle or revision. A fresh read must consider it before returning
            // a bundled session (including the recheck after invalid_grant).
            let mut bundle = self.bundle(cache)?.clone();
            bundle.insert(key.to_owned(), secret.clone());
            match self.save_bundle(cache, path, bundle) {
                Ok(()) => {
                    cache.reads.remove(key);
                    let cleanup = self.raw.delete_secret(key);
                    if fresh {
                        // Do not rotate or revoke while a stale legacy copy can
                        // still take precedence over the next bundled session.
                        cleanup?;
                    }
                }
                Err(error) if fresh => return Err(error),
                Err(_) => {
                    // Original item is still usable; don't keep attempting
                    // migration on passive reads until the next launch.
                    cache.reads.insert(key.to_owned(), Some(secret.clone()));
                }
            }
            Ok(Some(secret))
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadMode {
    Cached,
    Retry,
    Fresh,
}

impl<S: SecretStore> SecretStore for CredentialCache<S> {
    fn read_secret(&self, key: &str) -> Read {
        self.read(key, ReadMode::Cached)
    }

    fn read_secret_fresh(&self, key: &str) -> Read {
        self.read(key, ReadMode::Fresh)
    }

    fn retry_read_secret(&self, key: &str) -> Read {
        self.read(key, ReadMode::Retry)
    }

    fn supports_large_values(&self) -> bool {
        true
    }

    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String> {
        self.with_snapshot(|cache, path| {
            if cache.bundle.as_ref().is_some_and(Result::is_err) {
                cache.bundle = None;
            }
            let mut bundle = self.bundle(cache)?.clone();
            bundle.insert(key.to_owned(), secret.to_owned());
            self.save_bundle(cache, path, bundle)?;
            cache.reads.remove(key);
            Ok(())
        })
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.with_snapshot(|cache, path| {
            if cache.bundle.as_ref().is_some_and(Result::is_err) {
                cache.bundle = None;
            }
            let mut bundle = self.bundle(cache)?.clone();
            // Clear a legacy copy first, or it could be rediscovered
            // after a successful deletion from the bundle.
            self.publish_revision(cache, path)?;
            self.raw.delete_secret(key)?;
            cache.reads.insert(key.to_owned(), None);
            if bundle.remove(key).is_some() {
                let json = serde_json::to_string(&bundle)
                    .map_err(|_| "Could not encode credential bundle")?;
                self.raw.save_secret(BUNDLE, &json)?;
                cache.bundle = Some(Ok(bundle));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "credential_cache_tests.rs"]
mod tests;
