use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct MemoryKeychain {
    values: Mutex<Bundle>,
    reads: Mutex<Vec<String>>,
    deny_reads: AtomicBool,
    denied_key: Mutex<Option<String>>,
    deny_writes: AtomicBool,
}

impl SecretStore for Arc<MemoryKeychain> {
    fn read_secret(&self, key: &str) -> Read {
        self.reads.lock().unwrap().push(key.to_owned());
        if self.deny_reads.load(Ordering::Relaxed)
            || self.denied_key.lock().unwrap().as_deref() == Some(key)
        {
            return Err("access denied".into());
        }
        Ok(self.values.lock().unwrap().get(key).cloned())
    }

    fn save_secret(&self, key: &str, secret: &str) -> Result<(), String> {
        if self.deny_writes.load(Ordering::Relaxed) {
            return Err("write denied".into());
        }
        self.values
            .lock()
            .unwrap()
            .insert(key.into(), secret.into());
        Ok(())
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.values.lock().unwrap().remove(key);
        Ok(())
    }
}

#[test]
fn caches_hits_misses_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    raw.save_secret("open_ai", "test-key").unwrap();
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    for _ in 0..3 {
        assert_eq!(
            store.read_secret("open_ai").unwrap().as_deref(),
            Some("test-key")
        );
        assert_eq!(store.read_secret("gemini").unwrap(), None);
    }
    raw.deny_reads.store(true, Ordering::Relaxed);
    for _ in 0..3 {
        assert!(store.read_secret("anthropic").is_err());
    }
    assert_eq!(
        *raw.reads.lock().unwrap(),
        [BUNDLE, "open_ai", "gemini", "anthropic"]
    );
}

#[test]
fn macos_reads_one_item_for_all_stored_providers() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    let providers = [
        "ollama",
        "lm_studio",
        "open_ai",
        "gemini",
        "anthropic",
        "chatgpt_plan_session",
        "compatible-test",
    ];
    let bundle: Bundle = providers
        .iter()
        .map(|key| ((*key).into(), "test-value".into()))
        .collect();
    raw.save_secret(BUNDLE, &serde_json::to_string(&bundle).unwrap())
        .unwrap();
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    for _ in 0..3 {
        for provider in providers {
            assert_eq!(
                store.read_secret(provider).unwrap().as_deref(),
                Some("test-value")
            );
        }
    }
    assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE]);
}

#[test]
fn macos_bundle_denial_does_not_probe_legacy_items() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    raw.deny_reads.store(true, Ordering::Relaxed);
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    for key in ["open_ai", "gemini", "anthropic", "open_ai"] {
        assert!(store.read_secret(key).is_err());
    }
    assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE]);

    raw.deny_reads.store(false, Ordering::Relaxed);
    raw.save_secret(BUNDLE, r#"{"open_ai":"test-value"}"#)
        .unwrap();
    assert_eq!(
        store.retry_read_secret("open_ai").unwrap().as_deref(),
        Some("test-value")
    );
    assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE, BUNDLE]);
}

#[test]
fn migration_keeps_legacy_on_write_failure_and_retries_next_launch() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    raw.save_secret("open_ai", "test-key").unwrap();
    raw.deny_writes.store(true, Ordering::Relaxed);
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    for _ in 0..3 {
        assert_eq!(
            store.read_secret("open_ai").unwrap().as_deref(),
            Some("test-key")
        );
    }
    assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE, "open_ai"]);
    assert!(raw.values.lock().unwrap().contains_key("open_ai"));
    assert!(!raw.values.lock().unwrap().contains_key(BUNDLE));

    raw.deny_writes.store(false, Ordering::Relaxed);
    let relaunched = CredentialCache::new(raw.clone(), dir.path().into());
    assert_eq!(
        relaunched.read_secret("open_ai").unwrap().as_deref(),
        Some("test-key")
    );
    assert!(!raw.values.lock().unwrap().contains_key("open_ai"));
    let bundle: Bundle = serde_json::from_str(&raw.values.lock().unwrap()[BUNDLE]).unwrap();
    assert_eq!(bundle["open_ai"], "test-key");
}

#[test]
fn writes_are_visible_in_other_store_instances_and_keep_unrelated_keys() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    let gui = CredentialCache::new(raw.clone(), dir.path().into());
    let headless = CredentialCache::new(raw.clone(), dir.path().into());
    assert_eq!(headless.read_secret("open_ai").unwrap(), None);
    gui.save_secret("open_ai", "first").unwrap();
    assert_eq!(
        gui.read_secret("open_ai").unwrap().as_deref(),
        Some("first")
    );
    headless.save_secret("anthropic", "unrelated").unwrap();
    assert_eq!(
        headless.read_secret("open_ai").unwrap().as_deref(),
        Some("first")
    );
    gui.save_secret("open_ai", "second").unwrap();
    assert_eq!(
        headless.read_secret("open_ai").unwrap().as_deref(),
        Some("second")
    );
    gui.delete_secret("open_ai").unwrap();
    assert_eq!(gui.read_secret("open_ai").unwrap(), None);
    assert_eq!(headless.read_secret("open_ai").unwrap(), None);
    assert_eq!(
        gui.read_secret("anthropic").unwrap().as_deref(),
        Some("unrelated")
    );
}

#[test]
fn refresh_rechecks_successful_reads_without_reprompting_after_denial() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    raw.save_secret("chatgpt_plan_session", "old").unwrap();
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    let key = "chatgpt_plan_session";
    assert_eq!(store.read_secret(key).unwrap().as_deref(), Some("old"));
    raw.save_secret(key, "changed externally").unwrap();
    assert_eq!(
        store.read_secret_fresh(key).unwrap().as_deref(),
        Some("changed externally")
    );
    raw.deny_reads.store(true, Ordering::Relaxed);
    assert!(store.read_secret_fresh(key).is_err());
    assert!(store.read_secret_fresh(key).is_err());
    assert_eq!(
        *raw.reads.lock().unwrap(),
        [BUNDLE, key, BUNDLE, key, BUNDLE]
    );
}

#[test]
fn legacy_denial_stops_automatic_exploration_of_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MemoryKeychain::default());
    for key in ["open_ai", "gemini", "anthropic"] {
        raw.save_secret(key, "fixture").unwrap();
    }
    *raw.denied_key.lock().unwrap() = Some("open_ai".into());
    let store = CredentialCache::new(raw.clone(), dir.path().into());
    assert!(store.read_secret("open_ai").is_err());
    let _ = store.read_secret("gemini");
    let _ = store.read_secret("anthropic");
    assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE, "open_ai"]);
}

#[test]
fn explicit_provider_reads_retry_but_status_does_not() {
    for key in ["open_ai", "anthropic"] {
        let dir = tempfile::tempdir().unwrap();
        let raw = Arc::new(MemoryKeychain::default());
        raw.save_secret(key, "fixture").unwrap();
        *raw.denied_key.lock().unwrap() = Some(key.into());
        let store = CredentialCache::new(raw.clone(), dir.path().into());
        assert!(store.read_secret(key).is_err());
        *raw.denied_key.lock().unwrap() = None;
        assert!(store.read_secret(key).is_err());
        assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE, key]);
        assert_eq!(
            store.retry_read_secret(key).unwrap().as_deref(),
            Some("fixture")
        );
        assert_eq!(*raw.reads.lock().unwrap(), [BUNDLE, key, key]);
    }
}
