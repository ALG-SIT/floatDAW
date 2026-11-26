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
    bundled: bool,
    cache: Mutex<Snapshot>,
}

#[derive(Default)]
struct Snapshot {
    revision: Option<String>,
    bundle: Option<Result<Bundle, String>>,
    reads: HashMap<String, Read>,
}

impl<S: SecretStore> CredentialCache<S> {
    pub(super) fn new(raw: S, dir: PathBuf, bundled: bool) -> Self {
        Self {
            raw,
            dir,
            bundled,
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
            *cache = Snapshot {
                revision,
                ..Snapshot::default()
            };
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

    fn read(&self, key: &str, fresh: bool) -> Read {
        self.with_snapshot(|cache, path| {
            // Fresh OAuth reads must not reuse an old value, but must not
            // repeatedly prompt after a failed read, either.
            if fresh {
                if cache.bundle.as_ref().is_some_and(Result::is_ok) {
                    cache.bundle = None;
                }
                if cache.reads.get(key).is_some_and(Result::is_ok) {
                    cache.reads.remove(key);
                }
            }
            if self.bundled
                && let Some(secret) = self.bundle(cache)?.get(key)
            {
                return Ok(Some(secret.clone()));
            }
            if let Some(result) = cache.reads.get(key) {
                return result.clone();
            }
            let result = self.raw.read_secret(key);
            cache.reads.insert(key.to_owned(), result.clone());
            if self.bundled
                && let Ok(Some(secret)) = &result
            {
                let mut bundle = self.bundle(cache)?.clone();
                bundle.insert(key.to_owned(), secret.clone());
                // The original is still usable if the migration write fails.
                // Keep the read result in memory and retry on the next launch.
                if self.save_bundle(cache, path, bundle).is_ok() {
                    let _ = self.raw.delete_secret(key);
                    cache.reads.remove(key);
                }
            }
            result
        })
    }
}

impl<S: SecretStore> SecretStore for CredentialCache<S> {
    fn read_secret(&self, key: &str) -> Read {
        self.read(key, false)
    }

    fn read_secret_fresh(&self, key: &str) -> Read {
        self.read(key, true)
    }

    fn retry_failed_reads(&self) -> Result<(), String> {
        self.with_snapshot(|cache, _| {
            if cache.bundle.as_ref().is_some_and(Result::is_err) {
                cache.bundle = None;
            }
            cache.reads.retain(|_, result| result.is_ok());
            Ok(())
        })
    }

    fn supports_large_values(&self) -> bool {
        self.bundled
    }

    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String> {
        self.with_snapshot(|cache, path| {
            if self.bundled {
                if cache.bundle.as_ref().is_some_and(Result::is_err) {
                    cache.bundle = None;
                }
                let mut bundle = self.bundle(cache)?.clone();
                bundle.insert(key.to_owned(), secret.to_owned());
                self.save_bundle(cache, path, bundle)?;
                cache.reads.remove(key);
            } else {
                self.publish_revision(cache, path)?;
                self.raw.save_secret(key, secret)?;
                cache
                    .reads
                    .insert(key.to_owned(), Ok(Some(secret.to_owned())));
            }
            Ok(())
        })
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.with_snapshot(|cache, path| {
            if self.bundled {
                if cache.bundle.as_ref().is_some_and(Result::is_err) {
                    cache.bundle = None;
                }
                let mut bundle = self.bundle(cache)?.clone();
                // Clear a legacy copy first, or it could be rediscovered
                // after a successful deletion from the bundle.
                self.publish_revision(cache, path)?;
                self.raw.delete_secret(key)?;
                cache.reads.insert(key.to_owned(), Ok(None));
                if bundle.remove(key).is_some() {
                    let json = serde_json::to_string(&bundle)
                        .map_err(|_| "Could not encode credential bundle")?;
                    self.raw.save_secret(BUNDLE, &json)?;
                    cache.bundle = Some(Ok(bundle));
                }
            } else {
                self.publish_revision(cache, path)?;
                self.raw.delete_secret(key)?;
                cache.reads.insert(key.to_owned(), Ok(None));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[path = "credential_cache_tests.rs"]
mod tests;
