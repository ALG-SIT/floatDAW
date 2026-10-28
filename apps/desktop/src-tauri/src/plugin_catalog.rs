//! Projectless plug-in catalog and isolated, non-RT discovery lifecycle.

use float_plugin::{
    AuBackend, BackendKind, BuiltInBackend, ClapBackend, PluginBackend, PluginCapability,
    PluginDescriptor, PluginScanFailure, Vst3Backend,
};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const SCAN_TIMEOUT: Duration = Duration::from_secs(30);
const SCAN_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(25);
const SCAN_LOCK_TIMEOUT_PREFIX: &str = "plugin catalog scan lock wait timed out";

/// Maximum catalog cache accepted from disk; larger files are ignored.
const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;

/// Reports whether a scan start timestamp has exceeded its reporting deadline.
/// An expired worker is still alive and uncancellable (AU/CLAP discovery has no
/// timeout), so expiry never frees the slot — it only selects the rejection
/// message. Retries are rejected while the worker lives to keep worker count
/// bounded at one.
fn scan_slot_expired(started: Option<std::time::Instant>) -> bool {
    started.is_some_and(|started| started.elapsed() >= SCAN_TIMEOUT)
}

/// A catalog entry exposed to the projectless shell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginCatalogEntry {
    /// Stable backend-qualified identifier.
    pub id: String,
    /// Backend discriminator.
    pub backend: BackendKind,
    /// Display name.
    pub name: String,
    /// Effect, instrument, or MIDI role.
    pub role: PluginCapability,
    /// Whether the backend currently reports the plug-in as available.
    pub available: bool,
    /// Why a discovered candidate is unavailable, when applicable.
    pub availability_reason: Option<String>,
    /// Whether the user has enabled this plug-in.
    pub enabled: bool,
    /// Optional source bundle path.
    pub bundle_path: Option<PathBuf>,
}

/// Scan lifecycle state returned by the stable IPC contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginScanPhase {
    /// No scan has run yet.
    Idle,
    /// A background scan is running.
    Scanning,
    /// The last scan completed.
    Ready,
    /// The last scan failed.
    Failed,
    /// The scan exceeded its bounded reporting deadline.
    TimedOut,
}

/// Current startup scan activity, suitable for a short progress label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginScanStage {
    /// Enumerating installed bundle locations and fast backends.
    Discovering,
    /// Checking VST3 bundle fingerprints and validating new or changed bundles.
    Validating,
}

/// Progress and failure information for plug-in discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginScanStatus {
    /// Current lifecycle phase.
    pub phase: PluginScanPhase,
    /// Monotonic scan identifier.
    pub scan_id: u64,
    /// Number of descriptors discovered so far.
    pub discovered: usize,
    /// Current scan activity while a scan is in progress.
    pub stage: Option<PluginScanStage>,
    /// Whether the original scan worker is still active, including after its timeout.
    pub worker_running: bool,
    /// Failure or timeout detail safe for the UI.
    pub error: Option<String>,
}

/// Projectless catalog snapshot.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginCatalogSnapshot {
    /// Deduplicated catalog entries.
    pub plugins: Vec<PluginCatalogEntry>,
    /// Current scan status.
    pub status: PluginScanStatus,
}

#[derive(Clone, Debug)]
struct CatalogState {
    plugins: Vec<PluginCatalogEntry>,
    status: PluginScanStatus,
    started: Option<std::time::Instant>,
    cache_path: Option<PathBuf>,
    disabled: Vec<String>,
    next_subscription_id: u64,
    subscribers: Vec<(u64, std::sync::mpsc::SyncSender<()>)>,
}

/// Receives coalesced catalog-change notifications without retaining the manager lock.
pub(crate) struct PluginCatalogSubscription {
    receiver: std::sync::mpsc::Receiver<()>,
    state: Weak<Mutex<CatalogState>>,
    id: u64,
}

impl PluginCatalogSubscription {
    /// Waits for a catalog-change notification without retaining the manager lock.
    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<(), std::sync::mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    /// Reads the latest catalog after consuming a coalesced notification.
    pub(crate) fn latest_snapshot(&self) -> Option<PluginCatalogSnapshot> {
        let state = self.state.upgrade()?;
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(snapshot_of(&state))
    }
}

impl Drop for PluginCatalogSubscription {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade()
            && let Ok(mut state) = state.lock()
        {
            state.subscribers.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Thread-safe manager for app-level plug-in discovery and preferences.
#[derive(Clone, Default)]
pub struct PluginCatalogManager {
    state: Arc<Mutex<CatalogState>>,
}

impl std::fmt::Debug for PluginCatalogManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginCatalogManager")
            .finish_non_exhaustive()
    }
}

impl Default for CatalogState {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            status: PluginScanStatus {
                phase: PluginScanPhase::Idle,
                scan_id: 0,
                discovered: 0,
                stage: None,
                worker_running: false,
                error: None,
            },
            started: None,
            cache_path: None,
            disabled: Vec::new(),
            next_subscription_id: 1,
            subscribers: Vec::new(),
        }
    }
}

impl PluginCatalogManager {
    /// Locks catalog state, recovering from poisoning instead of failing closed.
    ///
    /// Catalog contents are re-derivable via rescan/restore, so a poisoned lock
    /// must not brick the catalog (or panic a timer-polled IPC command)
    /// permanently.
    fn lock_state(&self) -> std::sync::MutexGuard<'_, CatalogState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Populate a private catalog without discovering external plug-ins.
    pub(crate) fn seed_builtin_only(&self, disabled: &[String]) {
        let mut state = self.lock_state();
        state.plugins = catalog_entries(BuiltInBackend.scan(&[]), disabled);
        state.disabled = disabled.to_vec();
        state.status.phase = PluginScanPhase::Ready;
        state.status.discovered = state.plugins.len();
    }

    /// Restores the app-owned catalog once; current preferences always win over cache.
    pub fn restore_cache(
        &self,
        config_dir: &std::path::Path,
        disabled: &[String],
    ) -> Result<(), String> {
        let publication = {
            let mut state = self.lock_state();
            let mut changed = false;
            if state.cache_path.is_none() {
                let path = config_dir.join("plugin-catalog.json");
                // Cap the read itself: metadata alone cannot bound allocation.
                if let Some(plugins) = read_catalog(&path) {
                    state.plugins = plugins;
                    changed = true;
                    state.status.phase = PluginScanPhase::Ready;
                    state.status.discovered = state.plugins.len();
                    state.status.stage = None;
                }
                state.cache_path = Some(path);
            }
            state.disabled = disabled.to_vec();
            for entry in &mut state.plugins {
                let enabled = !disabled.contains(&entry.id);
                if entry.enabled != enabled {
                    entry.enabled = enabled;
                    changed = true;
                }
                if entry
                    .bundle_path
                    .as_ref()
                    .is_some_and(|path| !path.exists())
                {
                    let reason = "plugin bundle is no longer installed";
                    if entry.available || entry.availability_reason.as_deref() != Some(reason) {
                        entry.available = false;
                        entry.availability_reason = Some(reason.into());
                        changed = true;
                    }
                }
            }
            if changed {
                state.subscribers.clone()
            } else {
                Vec::new()
            }
        };
        notify_subscribers(publication);
        Ok(())
    }

    /// Returns the current catalog and bounded scan status.
    pub fn snapshot(&self) -> PluginCatalogSnapshot {
        let mut state = self.lock_state();
        if matches!(state.status.phase, PluginScanPhase::Scanning)
            && scan_slot_expired(state.started)
        {
            state.status.phase = PluginScanPhase::TimedOut;
            state.status.error = Some(
                "plugin scan exceeded 30 seconds; the worker may still be running — \
                 wait for it to finish or restart the app before scanning again"
                    .to_owned(),
            );
        }
        snapshot_of(&state)
    }

    /// Subscribes to catalog changes. The initial state is signaled immediately.
    pub(crate) fn subscribe(&self) -> PluginCatalogSubscription {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let id = {
            let mut state = self.lock_state();
            let id = state.next_subscription_id;
            state.next_subscription_id = state.next_subscription_id.saturating_add(1);
            state.subscribers.push((id, sender.clone()));
            id
        };
        let _ = sender.try_send(());
        PluginCatalogSubscription {
            receiver,
            state: Arc::downgrade(&self.state),
            id,
        }
    }

    /// Starts one non-RT background scan, rejecting overlapping requests.
    ///
    /// At most one scan worker ever exists: while a worker lives, retries are
    /// rejected — even past the reporting deadline, because the worker is
    /// uncancellable and launching another would leak threads without bound.
    pub fn start_scan(&self, settings: &crate::settings::PluginSettings) -> Result<u64, String> {
        self.start_scan_with_lock_timeout(settings, SCAN_TIMEOUT)
    }

    fn start_scan_with_lock_timeout(
        &self,
        settings: &crate::settings::PluginSettings,
        lock_wait_timeout: Duration,
    ) -> Result<u64, String> {
        #[cfg(test)]
        if intercept_admission() {
            return Ok(0);
        }
        let mut state = self.lock_state();
        if state.started.is_some() {
            if scan_slot_expired(state.started) {
                return Err(
                    "the previous plugin scan timed out but its worker is still \
                     running; wait for it to finish or restart the app before \
                     scanning again"
                        .to_owned(),
                );
            }
            return Err("a plugin scan is already running".to_owned());
        }
        state.status.scan_id = state.status.scan_id.saturating_add(1);
        let scan_id = state.status.scan_id;
        state.status.phase = PluginScanPhase::Scanning;
        state.status.discovered = 0;
        state.status.stage = Some(PluginScanStage::Discovering);
        state.status.error = None;
        state.started = Some(std::time::Instant::now());
        let manager = self.clone();
        let vst3_paths = settings.vst3_paths.clone();
        let clap_paths = settings.clap_paths.clone();
        state.disabled = settings.disabled.clone();
        let previous_plugins = state.plugins.clone();
        let cache_path = state.cache_path.clone();
        std::thread::Builder::new()
            .name("float-plugin-scan".to_owned())
            .spawn(move || {
                let mut scan_lock = None;
                let (previous_plugins, result) = match cache_path
                    .as_deref()
                    .map(|path| acquire_catalog_scan_lock(path, lock_wait_timeout))
                    .transpose()
                {
                    Err(error) => (previous_plugins, Ok(Err(error))),
                    Ok(lock) => {
                        scan_lock = lock;
                        // Another process may have completed a newer scan after
                        // this manager restored its startup cache. Read it only
                        // after acquiring the process lock to avoid overwriting
                        // that complete catalog with stale partial VST3 entries.
                        let previous_plugins =
                            latest_scan_catalog(cache_path.as_deref(), previous_plugins);
                        let result = std::panic::catch_unwind(|| {
                            let mut descriptors = BuiltInBackend.scan(&[]);
                            descriptors.extend(ClapBackend.scan(&clap_paths));
                            let au_error = match AuBackend.scan_detailed() {
                                Ok(plugins) => {
                                    descriptors.extend(plugins);
                                    None
                                }
                                Err(error) => Some(error),
                            };
                            // Show fast discovery immediately while isolated VST3 children run.
                            let interim = manager.state.lock().ok().and_then(|mut state| {
                                if state.status.scan_id != scan_id {
                                    return None;
                                }
                                let mut plugins =
                                    catalog_entries(descriptors.clone(), &state.disabled);
                                merge_previous_partial_vst3(
                                    &mut plugins,
                                    &previous_plugins,
                                    &[],
                                    &state.disabled,
                                );
                                state.plugins = plugins;
                                state.status.discovered = state.plugins.len();
                                state.status.stage = Some(PluginScanStage::Validating);
                                Some(state.subscribers.clone())
                            });
                            if let Some(subscribers) = interim {
                                notify_subscribers(subscribers);
                            }
                            let report =
                                Vst3Backend.scan_catalog(&vst3_paths, Duration::from_secs(27));
                            descriptors.extend(report.plugins);
                            Ok::<_, String>((
                                descriptors,
                                report.failures,
                                report.timed_out,
                                report.uninspected,
                                au_error,
                            ))
                        });
                        (previous_plugins, result)
                    }
                };
                let Ok(mut state) = manager.state.lock() else {
                    return;
                };
                if state.status.scan_id != scan_id {
                    return;
                }
                match result {
                    Ok(Ok((descriptors, failures, timed_out, uninspected, au_error))) => {
                        let mut plugins = catalog_entries(descriptors, &state.disabled);
                        if timed_out {
                            merge_previous_partial_vst3(
                                &mut plugins,
                                &previous_plugins,
                                &failures,
                                &state.disabled,
                            );
                        }
                        append_scan_failures(&mut plugins, &failures, &state.disabled);
                        state.status.phase = if timed_out {
                            PluginScanPhase::TimedOut
                        } else if failures.is_empty() && au_error.is_none() {
                            PluginScanPhase::Ready
                        } else {
                            PluginScanPhase::Failed
                        };
                        state.status.error =
                            scan_error_message(timed_out, uninspected, failures.len(), au_error);
                        state.status.discovered = plugins.len();
                        state.status.stage = None;
                        state.plugins = plugins;
                        if let Some(path) = &state.cache_path {
                            let _ = save_catalog(path, &state.plugins);
                        }
                    }
                    Ok(Err(error)) => {
                        state.status.phase = if error.starts_with(SCAN_LOCK_TIMEOUT_PREFIX) {
                            PluginScanPhase::TimedOut
                        } else {
                            PluginScanPhase::Failed
                        };
                        state.status.stage = None;
                        state.status.error = Some(error);
                        state.started = None;
                    }
                    Err(_) => {
                        state.status.phase = PluginScanPhase::Failed;
                        state.status.stage = None;
                        state.status.error =
                            Some("plugin scanner terminated unexpectedly".to_owned());
                    }
                }
                state.started = None;
                state.status.stage = None;
                let publication = state.subscribers.clone();
                drop(state);
                drop(scan_lock);
                notify_subscribers(publication);
            })
            .map_err(|error| {
                state.started = None;
                state.status.phase = PluginScanPhase::Failed;
                state.status.stage = None;
                state.status.error = Some(format!("could not start plugin scanner: {error}"));
                format!("could not start plugin scanner: {error}")
            })?;
        Ok(scan_id)
    }

    /// Updates enablement for one stable identifier in the in-memory catalog.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let publication = {
            let mut state = self.lock_state();
            let Some(entry) = state.plugins.iter_mut().find(|entry| entry.id == id) else {
                return Err("plugin is not present in the catalog".to_owned());
            };
            let changed = entry.enabled != enabled;
            entry.enabled = enabled;
            // Keep the disabled list in sync so a scan that completes afterwards
            // rebuilds entries with the same preference instead of clobbering it.
            if enabled {
                state.disabled.retain(|candidate| candidate != id);
            } else if !state.disabled.iter().any(|candidate| candidate == id) {
                state.disabled.push(id.to_owned());
            }
            if changed {
                state.subscribers.clone()
            } else {
                Vec::new()
            }
        };
        notify_subscribers(publication);
        Ok(())
    }

    /// Applies persisted disabled identifiers to an already loaded catalog.
    pub fn apply_disabled(&self, disabled: &[String]) -> Result<(), String> {
        let publication = {
            let mut state = self.lock_state();
            state.disabled = disabled.to_vec();
            let mut changed = false;
            for entry in &mut state.plugins {
                let enabled = !disabled.iter().any(|id| id == &entry.id);
                changed |= entry.enabled != enabled;
                entry.enabled = enabled;
            }
            if changed {
                state.subscribers.clone()
            } else {
                Vec::new()
            }
        };
        notify_subscribers(publication);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn publish_test_catalog(&self, plugins: Vec<PluginCatalogEntry>) {
        let subscribers = {
            let mut state = self.lock_state();
            state.plugins = plugins;
            state.status.phase = PluginScanPhase::Ready;
            // A published catalog counts as scanned: boot must not start a real
            // discovery pass that would replace the fixture with installed plug-ins.
            state.status.scan_id = state.status.scan_id.max(1);
            state.status.discovered = state.plugins.len();
            state.status.stage = None;
            state.subscribers.clone()
        };
        notify_subscribers(subscribers);
    }

    #[cfg(test)]
    pub(crate) fn subscriber_count_for_test(&self) -> usize {
        self.lock_state().subscribers.len()
    }
}

#[cfg(test)]
thread_local! {
    static ADMISSION_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct AdmissionGuard;

#[cfg(test)]
impl AdmissionGuard {
    pub(crate) fn new() -> Self {
        ADMISSION_COUNT.with(|count| assert!(count.replace(Some(0)).is_none()));
        Self
    }

    pub(crate) fn count(&self) -> usize {
        ADMISSION_COUNT.with(|count| count.get().expect("admission guard is active"))
    }
}

#[cfg(test)]
impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        ADMISSION_COUNT.with(|count| count.set(None));
    }
}

#[cfg(test)]
fn intercept_admission() -> bool {
    ADMISSION_COUNT.with(|count| match count.get() {
        Some(value) => {
            count.set(Some(value + 1));
            true
        }
        None => false,
    })
}

fn snapshot_of(state: &CatalogState) -> PluginCatalogSnapshot {
    let mut status = state.status.clone();
    status.worker_running = state.started.is_some();
    PluginCatalogSnapshot {
        plugins: state.plugins.clone(),
        status,
    }
}

fn notify_subscribers(subscribers: Vec<(u64, std::sync::mpsc::SyncSender<()>)>) {
    for (_, subscriber) in subscribers {
        // A queued token already guarantees that the receiver can read current state.
        let _ = subscriber.try_send(());
    }
}

fn read_catalog(path: &Path) -> Option<Vec<PluginCatalogEntry>> {
    let mut bounded = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_CACHE_BYTES + 1)
        .read_to_end(&mut bounded)
        .ok()?;
    if bounded.len() as u64 > MAX_CACHE_BYTES {
        return None;
    }
    serde_json::from_slice(&bounded).ok()
}

fn latest_scan_catalog(
    cache_path: Option<&Path>,
    in_memory_fallback: Vec<PluginCatalogEntry>,
) -> Vec<PluginCatalogEntry> {
    cache_path
        .and_then(read_catalog)
        .unwrap_or(in_memory_fallback)
}

/// Locks the app-wide catalog across desktop and headless processes.
///
/// The wait is bounded by the scan reporting deadline. Callers must not hold
/// the manager state mutex while waiting.
fn acquire_catalog_scan_lock(path: &Path, timeout: Duration) -> Result<std::fs::File, String> {
    let parent = path.parent().ok_or("catalog directory unavailable")?;
    std::fs::create_dir_all(parent).map_err(|_| "catalog directory unavailable")?;
    let lock_path = path.with_extension("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|_| "plugin catalog scan lock is unavailable")?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                let elapsed = started.elapsed();
                if elapsed >= timeout {
                    return Err(format!(
                        "{SCAN_LOCK_TIMEOUT_PREFIX}; another app instance may still be scanning"
                    ));
                }
                std::thread::sleep(SCAN_LOCK_RETRY_INTERVAL.min(timeout - elapsed));
            }
            Err(std::fs::TryLockError::Error(_)) => {
                return Err("plugin catalog scan lock could not be acquired".to_owned());
            }
        }
    }
}

fn save_catalog(path: &std::path::Path, plugins: &[PluginCatalogEntry]) -> Result<(), String> {
    let parent = path.parent().ok_or("catalog directory unavailable")?;
    std::fs::create_dir_all(parent).map_err(|_| "catalog directory unavailable")?;
    let temporary = parent.join(format!(".plugin-catalog-{}.tmp", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec(plugins).map_err(|_| "catalog could not be encoded")?;
    let result = std::fs::write(&temporary, bytes).and_then(|_| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|_| "catalog could not be saved".to_owned())
}

fn catalog_entries(
    descriptors: Vec<PluginDescriptor>,
    disabled: &[String],
) -> Vec<PluginCatalogEntry> {
    let mut entries = descriptors
        .into_iter()
        .map(|descriptor| {
            let id = plugin_key(descriptor.plugin_id.backend, &descriptor.plugin_id.id);
            let unavailable_reason = descriptor
                .name
                .contains("runtime not SDK-backed")
                .then(|| "VST3 SDK runtime is unavailable on this build".to_owned());
            PluginCatalogEntry {
                enabled: !disabled.iter().any(|candidate| candidate == &id),
                id,
                backend: descriptor.plugin_id.backend,
                name: descriptor.name,
                role: descriptor.capability,
                available: unavailable_reason.is_none(),
                availability_reason: unavailable_reason,
                bundle_path: descriptor.bundle_path,
            }
        })
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| left.id.cmp(&right.id));
    entries.dedup_by(|left, right| left.id == right.id);
    entries
}

fn plugin_key(backend: BackendKind, id: &str) -> String {
    let backend = match backend {
        BackendKind::BuiltIn => "builtin",
        BackendKind::Clap => "clap",
        BackendKind::Vst3 => "vst3",
        BackendKind::Au => "au",
    };
    format!("{backend}:{id}")
}

fn merge_previous_partial_vst3(
    plugins: &mut Vec<PluginCatalogEntry>,
    previous: &[PluginCatalogEntry],
    failures: &[PluginScanFailure],
    disabled: &[String],
) {
    plugins.extend(previous.iter().filter_map(|entry| {
        let bundle = entry.bundle_path.as_ref()?;
        (entry.backend == BackendKind::Vst3
            && entry.available
            && bundle.exists()
            && !failures.iter().any(|failure| {
                failure.bundle == *bundle && !failure.reason.starts_with("scan deadline exceeded")
            }))
        .then(|| {
            let mut entry = entry.clone();
            entry.enabled = !disabled.iter().any(|id| id == &entry.id);
            entry
        })
    }));
    plugins.sort_by(|left, right| left.id.cmp(&right.id));
    plugins.dedup_by(|left, right| left.id == right.id);
}

fn append_scan_failures(
    plugins: &mut Vec<PluginCatalogEntry>,
    failures: &[PluginScanFailure],
    _disabled: &[String],
) {
    for failure in failures {
        let retained_after_timeout = failure.reason.starts_with("scan deadline exceeded")
            && plugins.iter().any(|entry| {
                entry.backend == BackendKind::Vst3
                    && entry.available
                    && entry.bundle_path.as_ref() == Some(&failure.bundle)
            });
        if retained_after_timeout {
            continue;
        }
        let id = format!("vst3:{}", failure.bundle.display());
        plugins.push(PluginCatalogEntry {
            // A failed scan has no validated descriptor that could be enabled.
            // Keep the unavailable placeholder visibly and semantically disabled.
            enabled: false,
            id,
            backend: BackendKind::Vst3,
            name: failure
                .bundle
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            role: PluginCapability::Effect,
            available: false,
            availability_reason: Some(failure.reason.clone()),
            bundle_path: Some(failure.bundle.clone()),
        });
    }
}

fn scan_error_message(
    timed_out: bool,
    uninspected: usize,
    failure_count: usize,
    au_error: Option<String>,
) -> Option<String> {
    if timed_out {
        return Some(format!(
            "partial plugin catalog: {uninspected} VST3 candidate{} not inspected before the scan deadline",
            if uninspected == 1 { " was" } else { "s were" }
        ));
    }
    au_error.or_else(|| {
        (failure_count != 0)
            .then(|| format!("{failure_count} plugin candidates could not be inspected"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use float_plugin::PluginId;

    #[test]
    fn catalog_cache_restores_entries_and_applies_current_preferences() {
        let temporary = tempfile::tempdir().unwrap();
        let plugins = catalog_entries(
            vec![PluginDescriptor::effect(
                float_plugin::PluginId {
                    backend: BackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "Float EQ",
            )],
            &[],
        );
        save_catalog(&temporary.path().join("plugin-catalog.json"), &plugins).unwrap();
        let manager = PluginCatalogManager::default();
        manager
            .restore_cache(temporary.path(), &["builtin:float.eq".into()])
            .unwrap();
        let restored = manager.snapshot();
        assert_eq!(restored.plugins.len(), 1);
        assert!(!restored.plugins[0].enabled);
        assert!(matches!(restored.status.phase, PluginScanPhase::Ready));
        manager.apply_disabled(&[]).unwrap();
        assert!(manager.snapshot().plugins[0].enabled);
    }

    #[test]
    fn private_catalog_seeds_real_builtins_without_external_scan() {
        let manager = PluginCatalogManager::default();
        manager.seed_builtin_only(&["builtin:float.eq".into()]);
        let snapshot = manager.snapshot();
        let expected = catalog_entries(BuiltInBackend.scan(&[]), &["builtin:float.eq".into()]);
        assert!(!expected.is_empty());
        assert_eq!(snapshot.plugins.len(), expected.len());
        for entry in &expected {
            let actual = snapshot
                .plugins
                .iter()
                .find(|item| item.id == entry.id)
                .unwrap();
            assert_eq!(actual.enabled, entry.enabled);
            assert_eq!(actual.backend, BackendKind::BuiltIn);
        }
        assert!(
            snapshot
                .plugins
                .iter()
                .any(|item| item.id == "builtin:float.synth")
        );
        assert!(
            snapshot
                .plugins
                .iter()
                .any(|item| item.id == "builtin:float.eq" && !item.enabled)
        );
        assert_eq!(snapshot.status.scan_id, 0);
        assert!(!snapshot.status.worker_running);
    }

    #[test]
    fn malformed_cache_is_ignored_without_blocking_startup() {
        let temporary = tempfile::tempdir().unwrap();
        std::fs::write(temporary.path().join("plugin-catalog.json"), b"broken").unwrap();
        let manager = PluginCatalogManager::default();
        manager.restore_cache(temporary.path(), &[]).unwrap();
        assert!(manager.snapshot().plugins.is_empty());
    }

    #[test]
    fn cross_process_scan_lock_refreshes_complete_catalog_and_timeout_does_not_write_stale_cache() {
        const CHILD_ENV: &str = "FLOAT_PLUGIN_CATALOG_LOCK_TEST_CHILD";
        if let Some(cache_path) = std::env::var_os(CHILD_ENV) {
            let cache_path = PathBuf::from(cache_path);
            let bundle_dir =
                PathBuf::from(std::env::var_os("FLOAT_PLUGIN_CATALOG_BUNDLE_DIR").unwrap());
            let ready_path = PathBuf::from(std::env::var_os("FLOAT_PLUGIN_CATALOG_READY").unwrap());
            let release_path =
                PathBuf::from(std::env::var_os("FLOAT_PLUGIN_CATALOG_RELEASE").unwrap());
            let _lock = acquire_catalog_scan_lock(&cache_path, Duration::from_secs(5)).unwrap();
            std::fs::write(&ready_path, b"locked").unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while !release_path.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(release_path.exists(), "parent did not release child scan");
            let complete = vec![
                test_vst3_entry("complete-a", bundle_dir.join("CompleteA.vst3")),
                test_vst3_entry("complete-b", bundle_dir.join("CompleteB.vst3")),
            ];
            save_catalog(&cache_path, &complete).unwrap();
            return;
        }

        let temporary = tempfile::tempdir().unwrap();
        let config_dir = temporary.path();
        let cache_path = config_dir.join("plugin-catalog.json");
        let bundle_dir = config_dir.join("bundles");
        std::fs::create_dir_all(&bundle_dir).unwrap();
        let partial = vec![test_vst3_entry(
            "partial-a",
            bundle_dir.join("PartialA.vst3"),
        )];
        std::fs::write(bundle_dir.join("PartialA.vst3"), b"partial").unwrap();
        std::fs::write(bundle_dir.join("CompleteA.vst3"), b"complete a").unwrap();
        std::fs::write(bundle_dir.join("CompleteB.vst3"), b"complete b").unwrap();
        save_catalog(&cache_path, &partial).unwrap();

        let ready_path = config_dir.join("child-ready");
        let release_path = config_dir.join("child-release");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("plugin_catalog::tests::cross_process_scan_lock_refreshes_complete_catalog_and_timeout_does_not_write_stale_cache")
            .arg("--nocapture")
            .env(CHILD_ENV, &cache_path)
            .env("FLOAT_PLUGIN_CATALOG_BUNDLE_DIR", &bundle_dir)
            .env("FLOAT_PLUGIN_CATALOG_READY", &ready_path)
            .env("FLOAT_PLUGIN_CATALOG_RELEASE", &release_path)
            .spawn()
            .unwrap();
        let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !ready_path.exists() && std::time::Instant::now() < ready_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ready_path.exists(), "child did not acquire scan lock");

        let manager = PluginCatalogManager::default();
        manager.restore_cache(config_dir, &[]).unwrap();
        manager
            .start_scan_with_lock_timeout(
                &crate::settings::PluginSettings::default(),
                Duration::from_millis(75),
            )
            .unwrap();
        let worker_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let completed_status = loop {
            let status = manager.snapshot().status;
            if !status.worker_running {
                break status;
            }
            assert!(
                std::time::Instant::now() < worker_deadline,
                "lock timeout worker stuck"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(completed_status.phase, PluginScanPhase::TimedOut);
        assert!(
            completed_status
                .error
                .as_deref()
                .unwrap()
                .starts_with(SCAN_LOCK_TIMEOUT_PREFIX)
        );
        assert_eq!(manager.snapshot().plugins, partial);
        assert_eq!(read_catalog(&cache_path).unwrap(), partial);

        let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
        let (fresh_tx, fresh_rx) = std::sync::mpsc::channel();
        let waiting_path = cache_path.clone();
        std::thread::spawn(move || {
            waiting_tx.send(()).unwrap();
            let _lock = acquire_catalog_scan_lock(&waiting_path, Duration::from_secs(5)).unwrap();
            fresh_tx
                .send(latest_scan_catalog(Some(&waiting_path), Vec::new()))
                .unwrap();
        });
        waiting_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(
            fresh_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        std::fs::write(&release_path, b"publish complete catalog").unwrap();
        assert!(child.wait().unwrap().success());
        let fresh = fresh_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut retained = Vec::new();
        merge_previous_partial_vst3(&mut retained, &fresh, &[], &[]);
        assert_eq!(
            retained
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["vst3:complete-a", "vst3:complete-b"]
        );
    }

    fn test_vst3_entry(id: &str, bundle_path: PathBuf) -> PluginCatalogEntry {
        PluginCatalogEntry {
            id: format!("vst3:{id}"),
            backend: BackendKind::Vst3,
            name: id.to_owned(),
            role: PluginCapability::Effect,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: Some(bundle_path),
        }
    }

    #[test]
    fn unchanged_cache_restore_does_not_publish_repeated_catalog_events() {
        let temporary = tempfile::tempdir().unwrap();
        let manager = PluginCatalogManager::default();
        let subscription = manager.subscribe();
        subscription
            .recv_timeout(Duration::from_millis(10))
            .unwrap();

        manager.restore_cache(temporary.path(), &[]).unwrap();
        manager.restore_cache(temporary.path(), &[]).unwrap();
        assert!(matches!(
            subscription.recv_timeout(Duration::from_millis(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));

        let nonempty = tempfile::tempdir().unwrap();
        let plugins = catalog_entries(
            vec![PluginDescriptor::effect(
                PluginId {
                    backend: BackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "Float EQ",
            )],
            &[],
        );
        save_catalog(&nonempty.path().join("plugin-catalog.json"), &plugins).unwrap();
        let populated = PluginCatalogManager::default();
        let populated_subscription = populated.subscribe();
        populated_subscription
            .recv_timeout(Duration::from_millis(10))
            .unwrap();
        populated.restore_cache(nonempty.path(), &[]).unwrap();
        populated_subscription
            .recv_timeout(Duration::from_millis(10))
            .unwrap();
        populated.restore_cache(nonempty.path(), &[]).unwrap();
        assert!(matches!(
            populated_subscription.recv_timeout(Duration::from_millis(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn catalog_subscription_coalesces_changes_and_reads_the_latest_snapshot() {
        let manager = PluginCatalogManager::default();
        let subscription = manager.subscribe();
        subscription
            .recv_timeout(Duration::from_millis(10))
            .unwrap();
        for index in 0..100 {
            manager.publish_test_catalog(vec![PluginCatalogEntry {
                id: "vst3:fixture".into(),
                backend: BackendKind::Vst3,
                name: format!("Fixture {index}"),
                role: PluginCapability::Instrument,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            }]);
        }

        subscription
            .recv_timeout(Duration::from_millis(10))
            .unwrap();
        let latest = subscription.latest_snapshot().unwrap();
        assert_eq!(latest.plugins[0].name, "Fixture 99");
        assert!(matches!(latest.status.phase, PluginScanPhase::Ready));
        assert!(matches!(
            subscription.recv_timeout(Duration::from_millis(10)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn catalog_deduplicates_by_backend_qualified_id_and_preserves_role() {
        let descriptor = PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::BuiltIn,
                id: "float.synth".to_owned(),
            },
            name: "Float Synth".to_owned(),
            stereo_audio_effect: false,
            capability: PluginCapability::Instrument,
            bundle_path: None,
        };
        let entries = catalog_entries(vec![descriptor.clone(), descriptor], &[]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "builtin:float.synth");
        assert_eq!(entries[0].role, PluginCapability::Instrument);
    }

    #[test]
    fn disabled_preferences_are_applied_to_full_stable_key() {
        let descriptor = PluginDescriptor::effect(
            float_plugin::PluginId {
                backend: BackendKind::BuiltIn,
                id: "float.eq".to_owned(),
            },
            "Float EQ",
        );
        let entries = catalog_entries(vec![descriptor], &["builtin:float.eq".to_owned()]);
        assert!(!entries[0].enabled);
    }

    #[test]
    fn timed_out_scan_cannot_be_started_again_until_old_worker_finishes() {
        let manager = PluginCatalogManager::default();
        {
            let mut state = manager.state.lock().unwrap();
            state.status.phase = PluginScanPhase::Scanning;
            state.started = Some(std::time::Instant::now() - SCAN_TIMEOUT);
        }
        assert!(matches!(
            manager.snapshot().status.phase,
            PluginScanPhase::TimedOut
        ));
        assert!(
            manager
                .start_scan(&crate::settings::PluginSettings::default())
                .is_err()
        );
    }

    #[test]
    fn completed_timeout_status_explicitly_reports_a_partial_catalog() {
        let error = scan_error_message(true, 4, 1, None).unwrap();
        assert_eq!(
            error,
            "partial plugin catalog: 4 VST3 candidates were not inspected before the scan deadline"
        );
    }

    #[test]
    fn scan_progress_and_timeout_keep_previously_verified_uninspected_entries() {
        let temporary = tempfile::tempdir().unwrap();
        let retained_bundle = temporary.path().join("Retained.vst3");
        let rejected_bundle = temporary.path().join("Rejected.vst3");
        std::fs::write(&retained_bundle, b"retained").unwrap();
        std::fs::write(&rejected_bundle, b"rejected").unwrap();
        let previous = vec![
            PluginCatalogEntry {
                id: "vst3:retained".into(),
                backend: BackendKind::Vst3,
                name: "Retained".into(),
                role: PluginCapability::Effect,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: Some(retained_bundle.clone()),
            },
            PluginCatalogEntry {
                id: "vst3:rejected".into(),
                backend: BackendKind::Vst3,
                name: "Rejected".into(),
                role: PluginCapability::Effect,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: Some(rejected_bundle.clone()),
            },
        ];
        let failures = vec![
            PluginScanFailure {
                bundle: retained_bundle,
                reason: "scan deadline exceeded".into(),
            },
            PluginScanFailure {
                bundle: rejected_bundle,
                reason: "plugin scanner terminated unexpectedly".into(),
            },
        ];
        let built_in = catalog_entries(
            vec![PluginDescriptor::effect(
                float_plugin::PluginId {
                    backend: BackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "Float EQ",
            )],
            &[],
        );
        let mut interim = built_in;

        // The live progress snapshot must retain the last successful VST3
        // catalog while fast backends are published.
        merge_previous_partial_vst3(&mut interim, &previous, &[], &[]);
        assert_eq!(interim.len(), 3);

        // A timeout keeps verified bundles that were not inspected, but drops
        // bundles which actually failed validation.
        let mut timed_out = Vec::new();
        merge_previous_partial_vst3(&mut timed_out, &previous, &failures, &[]);

        assert_eq!(
            timed_out
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["vst3:retained"]
        );
    }

    #[test]
    fn timeout_placeholder_does_not_duplicate_retained_available_bundle_classes() {
        let temporary = tempfile::tempdir().unwrap();
        let bundle = temporary.path().join("MultiClass.vst3");
        std::fs::write(&bundle, b"plugin bundle").unwrap();
        let previous = ["instrument", "effect"]
            .into_iter()
            .map(|class| PluginCatalogEntry {
                id: format!("vst3:{class}"),
                backend: BackendKind::Vst3,
                name: format!("MultiClass {class}"),
                role: PluginCapability::Effect,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: Some(bundle.clone()),
            })
            .collect::<Vec<_>>();
        let timed_out = [PluginScanFailure {
            bundle: bundle.clone(),
            reason: "scan deadline exceeded".into(),
        }];

        // A cached bundle may expose multiple plugin classes. Keep each
        // available class and omit the conflicting unavailable placeholder.
        let mut partial = Vec::new();
        merge_previous_partial_vst3(&mut partial, &previous, &timed_out, &[]);
        append_scan_failures(&mut partial, &timed_out, &[]);
        assert_eq!(partial.len(), 2);
        assert!(partial.iter().all(|entry| entry.available));
        assert_eq!(
            partial
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["vst3:effect", "vst3:instrument"]
        );

        // Without a verified cached class, the timeout placeholder explains
        // why the bundle is currently unavailable.
        let mut first_scan = Vec::new();
        append_scan_failures(&mut first_scan, &timed_out, &[]);
        assert_eq!(first_scan.len(), 1);
        assert!(!first_scan[0].available);
        assert!(!first_scan[0].enabled);
        assert_eq!(
            first_scan[0].availability_reason.as_deref(),
            Some("scan deadline exceeded")
        );

        // A hard validation failure invalidates cached availability and keeps
        // the unavailable placeholder as the sole entry for that bundle.
        let hard_failure = [PluginScanFailure {
            bundle: bundle.clone(),
            reason: "plugin scanner terminated unexpectedly".into(),
        }];
        let mut rejected = Vec::new();
        merge_previous_partial_vst3(&mut rejected, &previous, &hard_failure, &[]);
        append_scan_failures(&mut rejected, &hard_failure, &[]);
        assert_eq!(rejected.len(), 1);
        assert!(!rejected[0].available);
        assert!(!rejected[0].enabled);
        assert_eq!(rejected[0].bundle_path.as_ref(), Some(&bundle));
    }

    #[test]
    fn partial_vst3_merge_respects_disable_changes_made_during_scan() {
        let temporary = tempfile::tempdir().unwrap();
        let bundle = temporary.path().join("Plugin.vst3");
        std::fs::write(&bundle, b"plugin bundle").unwrap();
        let previous = PluginCatalogEntry {
            id: "vst3:plugin".into(),
            backend: BackendKind::Vst3,
            name: "Plugin".into(),
            role: PluginCapability::Effect,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: Some(bundle),
        };
        let manager = PluginCatalogManager::default();
        manager.publish_test_catalog(vec![previous.clone()]);

        // A manual disable made after the scan captured `previous_plugins`
        // must win when an interim or timeout snapshot merges that old entry.
        manager.set_enabled("vst3:plugin", false).unwrap();
        let disabled = manager.state.lock().unwrap().disabled.clone();
        let mut interim = Vec::new();
        merge_previous_partial_vst3(
            &mut interim,
            std::slice::from_ref(&previous),
            &[],
            &disabled,
        );
        assert_eq!(interim.len(), 1);
        assert!(!interim[0].enabled);

        let mut timed_out = Vec::new();
        merge_previous_partial_vst3(
            &mut timed_out,
            std::slice::from_ref(&previous),
            &[],
            &disabled,
        );
        assert_eq!(timed_out.len(), 1);
        assert!(!timed_out[0].enabled);
    }

    #[test]
    fn overlapping_scan_is_rejected_without_spawning_a_worker() {
        let manager = PluginCatalogManager::default();
        {
            let mut state = manager.state.lock().unwrap();
            state.status.phase = PluginScanPhase::Scanning;
            state.status.scan_id = 7;
            state.started = Some(std::time::Instant::now());
        }
        let error = manager
            .start_scan(&crate::settings::PluginSettings::default())
            .unwrap_err();
        assert_eq!(error, "a plugin scan is already running");
        // Rejection happens before any spawn: the slot is untouched.
        let state = manager.state.lock().unwrap();
        assert_eq!(state.status.scan_id, 7);
        assert!(state.started.is_some());
    }

    #[test]
    fn stale_worker_rejection_is_bounded_and_tells_user_to_wait_or_restart() {
        let manager = PluginCatalogManager::default();
        {
            let mut state = manager.state.lock().unwrap();
            state.status.phase = PluginScanPhase::Scanning;
            state.status.scan_id = 7;
            state.started = Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        }
        // Every retry is rejected before spawning: no retry may launch another
        // uncancellable worker, so worker count stays bounded at one no matter
        // how often the user retries.
        for _ in 0..3 {
            let error = manager
                .start_scan(&crate::settings::PluginSettings::default())
                .unwrap_err();
            assert!(
                error.contains("wait for it to finish or restart the app"),
                "unexpected rejection message: {error}"
            );
        }
        let state = manager.state.lock().unwrap();
        assert_eq!(state.status.scan_id, 7);
        assert!(state.started.is_some());
    }

    #[test]
    fn timed_out_snapshot_status_tells_user_to_wait_or_restart() {
        let manager = PluginCatalogManager::default();
        {
            let mut state = manager.state.lock().unwrap();
            state.status.phase = PluginScanPhase::Scanning;
            state.started = Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        }
        let status = manager.snapshot().status;
        assert!(matches!(status.phase, PluginScanPhase::TimedOut));
        let error = status.error.expect("timed-out scan must carry guidance");
        assert!(
            error.contains("wait for it to finish or restart the app"),
            "unexpected timeout message: {error}"
        );
    }

    #[test]
    fn scan_status_reports_worker_alive_until_it_exits_after_timeout() {
        let manager = PluginCatalogManager::default();
        {
            let mut state = manager.state.lock().unwrap();
            state.status.phase = PluginScanPhase::Scanning;
            state.started = Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        }

        let timed_out = manager.snapshot().status;
        assert_eq!(timed_out.phase, PluginScanPhase::TimedOut);
        assert!(timed_out.worker_running);

        manager.state.lock().unwrap().started = None;
        assert!(!manager.snapshot().status.worker_running);
    }

    #[test]
    fn set_enabled_keeps_disabled_list_consistent_for_later_scans() {
        let temporary = tempfile::tempdir().unwrap();
        let plugins = catalog_entries(
            vec![PluginDescriptor::effect(
                float_plugin::PluginId {
                    backend: BackendKind::BuiltIn,
                    id: "float.eq".to_owned(),
                },
                "Float EQ",
            )],
            &[],
        );
        save_catalog(&temporary.path().join("plugin-catalog.json"), &plugins).unwrap();
        let manager = PluginCatalogManager::default();
        manager.restore_cache(temporary.path(), &[]).unwrap();
        manager.set_enabled("builtin:float.eq", false).unwrap();
        // Repeated toggles must not duplicate the identifier.
        manager.set_enabled("builtin:float.eq", false).unwrap();
        {
            let state = manager.state.lock().unwrap();
            assert!(!state.plugins[0].enabled);
            assert_eq!(state.disabled, vec!["builtin:float.eq".to_owned()]);
        }
        manager.set_enabled("builtin:float.eq", true).unwrap();
        {
            let state = manager.state.lock().unwrap();
            assert!(state.plugins[0].enabled);
            assert!(state.disabled.is_empty());
        }
        assert!(manager.set_enabled("builtin:missing", false).is_err());
    }

    #[test]
    fn snapshot_survives_a_poisoned_catalog_lock() {
        let manager = PluginCatalogManager::default();
        let poisoner = manager.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.state.lock().unwrap();
            panic!("intentional catalog lock poison");
        })
        .join();
        // Must not panic across the IPC boundary; the settings UI polls this.
        let snapshot = manager.snapshot();
        assert!(matches!(snapshot.status.phase, PluginScanPhase::Idle));
        // Recovery is uniform: every catalog method keeps working after poison
        // instead of failing closed with "plugin catalog unavailable".
        // (The poison flag itself persists by Mutex design, so keep recovering
        // via lock_state rather than a bare lock().unwrap() here.)
        manager
            .apply_disabled(&["builtin:float.eq".into()])
            .unwrap();
        let state = manager.lock_state();
        assert_eq!(state.disabled, vec!["builtin:float.eq".to_owned()]);
    }

    #[test]
    fn oversized_cache_is_ignored_without_blocking_startup() {
        let temporary = tempfile::tempdir().unwrap();
        let pessimistic = vec![b'x'; MAX_CACHE_BYTES as usize + 1];
        std::fs::write(temporary.path().join("plugin-catalog.json"), pessimistic).unwrap();
        let manager = PluginCatalogManager::default();
        manager.restore_cache(temporary.path(), &[]).unwrap();
        let snapshot = manager.snapshot();
        assert!(snapshot.plugins.is_empty());
        assert!(matches!(snapshot.status.phase, PluginScanPhase::Idle));
    }
}
