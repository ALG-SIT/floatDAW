//! Projectless plug-in catalog and isolated, non-RT discovery lifecycle.

use float_plugin::{
    AuBackend, BackendKind, BuiltInBackend, CLAP_SCAN_BUDGET, ClapBackend, PluginBackend,
    PluginCapability, PluginDescriptor, PluginScanFailure, Vst3Backend,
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
    /// ADR-0140 confidence label for this backend on the running OS.
    ///
    /// Recomputed whenever a cached catalog is read, so a catalog written by
    /// another build or before this field existed never carries a stale label.
    #[serde(default)]
    pub support: float_plugin::PluginSupportLevel,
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

/// Reason an incomplete scan stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginScanStopReason {
    /// Consecutive passes did not reduce the remaining count.
    NoProgress,
    /// Bundle enumeration did not complete within the budget.
    DiscoveryTimeout,
    /// The process-wide scan lock could not be acquired in time.
    LockTimeout,
    /// The worker failed to start or terminated unexpectedly.
    WorkerFailed,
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
    /// Current pass, starting at one.
    pub pass_index: u32,
    /// Remaining bundles when enumeration completed.
    pub remaining_bundles: Option<usize>,
    /// Reason an incomplete scan stopped.
    pub stop_reason: Option<PluginScanStopReason>,
    /// Generation of the published catalog.
    pub catalog_revision: u64,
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
    #[cfg(test)]
    test_scan: Option<
        Arc<dyn Fn() -> float_plugin::Vst3CatalogReport + Send + Sync + std::panic::RefUnwindSafe>,
    >,
    #[cfg(test)]
    test_backend_wait: Option<Arc<dyn Fn(BackendKind) + Send + Sync + std::panic::RefUnwindSafe>>,
    #[cfg(test)]
    test_clap_scan: Option<
        Arc<dyn Fn() -> float_plugin::ClapCatalogReport + Send + Sync + std::panic::RefUnwindSafe>,
    >,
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
                pass_index: 1,
                remaining_bundles: None,
                stop_reason: None,
                catalog_revision: 0,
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
        let plugins = catalog_entries(BuiltInBackend.scan(&[]), disabled);
        replace_catalog(&mut state, plugins);
        state.disabled = disabled.to_vec();
        state.status.phase = PluginScanPhase::Ready;
        state.status.discovered = state.plugins.len();
    }

    /// Refreshes the catalog with the current app plug-in settings.
    pub(crate) fn refresh_settings(
        &self,
        config_dir: &Path,
    ) -> Result<crate::settings::PluginSettings, String> {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
        self.restore_cache(config_dir, &settings.plugins.disabled)?;
        Ok(settings.plugins)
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
                state.status.catalog_revision = state.status.catalog_revision.saturating_add(1);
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

    /// Looks up a catalog display name without cloning the catalog snapshot.
    pub(crate) fn plugin_display_name(&self, id: &str) -> Option<String> {
        self.lock_state()
            .plugins
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.name.clone())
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
        #[cfg(any(test, feature = "test-support"))]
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
        state.status.pass_index = 1;
        state.status.remaining_bundles = None;
        state.status.stop_reason = None;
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
                let lock = cache_path
                    .as_deref()
                    .map(|path| acquire_catalog_scan_lock(path, lock_wait_timeout))
                    .transpose();
                let result = std::panic::catch_unwind(|| -> Result<(), String> {
                    let _scan_lock = lock?;
                    let mut previous = latest_scan_catalog(cache_path.as_deref(), previous_plugins);
                    #[cfg(test)]
                    let mocked = manager.test_scan.is_some();
                    #[cfg(not(test))]
                    let mocked = false;
                    let mut descriptors = if mocked {
                        Vec::new()
                    } else {
                        BuiltInBackend.scan(&[])
                    };
                    #[cfg(test)]
                    if let Some(wait) = &manager.test_backend_wait {
                        wait(BackendKind::Clap);
                    }
                    // Mocked scans see no installed CLAP; a complete, empty report.
                    let mut clap_report = float_plugin::ClapCatalogReport {
                        discovery_complete: true,
                        ..Default::default()
                    };
                    #[cfg(test)]
                    if let Some(scan) = &manager.test_clap_scan {
                        clap_report = scan();
                    } else if !mocked {
                        clap_report = ClapBackend.scan_catalog(&clap_paths, CLAP_SCAN_BUDGET);
                    }
                    #[cfg(not(test))]
                    if !mocked {
                        clap_report = ClapBackend.scan_catalog(&clap_paths, CLAP_SCAN_BUDGET);
                    }
                    // A CLAP pass that ran out of budget is partial, like a VST3 one; the
                    // CLAP scan is not continued, so it is reported when the scan ends.
                    let clap_partial = clap_report.timed_out
                        || !clap_report.discovery_complete
                        || clap_report.uninspected > 0;
                    let clap_discovery_complete = clap_report.discovery_complete;
                    let clap_remaining = if clap_discovery_complete {
                        clap_report.uninspected
                    } else {
                        0
                    };
                    descriptors.extend(clap_report.plugins);
                    let clap_failures = clap_report.failures;
                    #[cfg(test)]
                    if let Some(wait) = &manager.test_backend_wait {
                        wait(BackendKind::Au);
                    }
                    let au_error = match if mocked {
                        Ok(Vec::new())
                    } else {
                        AuBackend.scan_detailed()
                    } {
                        Ok(plugins) => {
                            descriptors.extend(plugins);
                            None
                        }
                        Err(error) => Some(error),
                    };
                    {
                        let mut state = manager.lock_state();
                        let mut plugins = catalog_entries(descriptors.clone(), &state.disabled);
                        merge_previous_partial_vst3(&mut plugins, &previous, &[], &state.disabled);
                        append_clap_failures(&mut plugins, &clap_failures);
                        replace_catalog(&mut state, plugins);
                        state.status.discovered = state.plugins.len();
                        state.status.stage = Some(PluginScanStage::Validating);
                        let subscribers = state.subscribers.clone();
                        drop(state);
                        notify_subscribers(subscribers);
                    }
                    let mut last_remaining = None;
                    loop {
                        #[cfg(test)]
                        let report = if let Some(scan) = &manager.test_scan {
                            scan()
                        } else {
                            Vst3Backend.scan_catalog(&vst3_paths, Duration::from_secs(27))
                        };
                        #[cfg(not(test))]
                        let report = Vst3Backend.scan_catalog(&vst3_paths, Duration::from_secs(27));
                        let remaining = report.discovery_complete.then_some(report.uninspected);
                        let shown_remaining = remaining.map(|left| left + clap_remaining);
                        let stop = if remaining.is_none() {
                            Some(PluginScanStopReason::DiscoveryTimeout)
                        } else if report.uninspected > 0
                            && last_remaining.is_some_and(|last| report.uninspected >= last)
                        {
                            Some(PluginScanStopReason::NoProgress)
                        } else {
                            None
                        };
                        let continuing = stop.is_none() && report.uninspected > 0;
                        let mut state = manager.lock_state();
                        let mut all = descriptors.clone();
                        all.extend(report.plugins);
                        let mut plugins = catalog_entries(all, &state.disabled);
                        if report.timed_out || !report.discovery_complete || report.uninspected > 0
                        {
                            merge_previous_partial_vst3(
                                &mut plugins,
                                &previous,
                                &report.failures,
                                &state.disabled,
                            );
                        }
                        append_scan_failures(&mut plugins, &report.failures, &state.disabled);
                        append_clap_failures(&mut plugins, &clap_failures);
                        replace_catalog(&mut state, plugins);
                        state.status.discovered = state.plugins.len();
                        state.status.remaining_bundles = shown_remaining;
                        let clap_stop =
                            (!continuing && clap_partial).then_some(if clap_discovery_complete {
                                PluginScanStopReason::NoProgress
                            } else {
                                PluginScanStopReason::DiscoveryTimeout
                            });
                        state.status.stop_reason = stop.clone().or(clap_stop.clone());
                        if !continuing {
                            state.status.phase = if stop.is_some() || clap_stop.is_some() {
                                PluginScanPhase::TimedOut
                            } else if report.failures.is_empty()
                                && clap_failures.is_empty()
                                && au_error.is_none()
                            {
                                PluginScanPhase::Ready
                            } else {
                                PluginScanPhase::Failed
                            };
                            let error = if stop == Some(PluginScanStopReason::DiscoveryTimeout) {
                                Some(
                                    "plugin bundle discovery exceeded the scan deadline".to_owned(),
                                )
                            } else {
                                scan_error_message(
                                    stop.is_some(),
                                    report.uninspected,
                                    report.failures.len() + clap_failures.len(),
                                    au_error.clone(),
                                )
                            };
                            let clap_note =
                                clap_partial_message(clap_discovery_complete, clap_remaining);
                            state.status.error = match (error, clap_note) {
                                (Some(error), Some(note)) => Some(format!("{error}; {note}")),
                                (error, note) => error.or(note),
                            };
                            state.status.stage = None;
                            state.started = None;
                        } else if scan_slot_expired(state.started) {
                            state.status.phase = PluginScanPhase::TimedOut;
                        }
                        if let Some(path) = &state.cache_path {
                            let _ = save_catalog(path, &state.plugins);
                        }
                        previous = state.plugins.clone();
                        let subscribers = state.subscribers.clone();
                        drop(state);
                        notify_subscribers(subscribers);
                        if !continuing {
                            break;
                        }
                        last_remaining = remaining;
                        let mut state = manager.lock_state();
                        state.status.pass_index = state.status.pass_index.saturating_add(1);
                    }
                    Ok(())
                });
                if !matches!(result, Ok(Ok(()))) {
                    let mut state = manager.lock_state();
                    let error = match result {
                        Ok(Err(error)) => error,
                        _ => "plugin scanner terminated unexpectedly".to_owned(),
                    };
                    let lock_timeout = error.starts_with(SCAN_LOCK_TIMEOUT_PREFIX);
                    state.status.phase = if lock_timeout {
                        PluginScanPhase::TimedOut
                    } else {
                        PluginScanPhase::Failed
                    };
                    state.status.stop_reason = Some(if lock_timeout {
                        PluginScanStopReason::LockTimeout
                    } else {
                        PluginScanStopReason::WorkerFailed
                    });
                    state.status.error = Some(error);
                    state.status.stage = None;
                    state.started = None;
                    let subscribers = state.subscribers.clone();
                    drop(state);
                    notify_subscribers(subscribers);
                }
            })
            .map_err(|error| {
                state.started = None;
                state.status.phase = PluginScanPhase::Failed;
                state.status.stop_reason = Some(PluginScanStopReason::WorkerFailed);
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
                state.status.catalog_revision = state.status.catalog_revision.saturating_add(1);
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
                state.status.catalog_revision = state.status.catalog_revision.saturating_add(1);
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
            replace_catalog(&mut state, plugins);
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

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ADMISSION_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) struct AdmissionGuard;

#[cfg(any(test, feature = "test-support"))]
impl AdmissionGuard {
    pub(crate) fn new() -> Self {
        ADMISSION_COUNT.with(|count| assert!(count.replace(Some(0)).is_none()));
        Self
    }

    pub(crate) fn count(&self) -> usize {
        ADMISSION_COUNT.with(|count| count.get().expect("admission guard is active"))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        ADMISSION_COUNT.with(|count| count.set(None));
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Counts startup admissions on this thread until the returned probe is dropped.
pub fn observe_admissions() -> impl Fn() -> usize {
    let guard = AdmissionGuard::new();
    move || guard.count()
}

#[cfg(any(test, feature = "test-support"))]
fn intercept_admission() -> bool {
    ADMISSION_COUNT.with(|count| match count.get() {
        Some(value) => {
            count.set(Some(value + 1));
            true
        }
        None => false,
    })
}

fn replace_catalog(state: &mut CatalogState, plugins: Vec<PluginCatalogEntry>) {
    if state.plugins != plugins {
        state.status.catalog_revision = state.status.catalog_revision.saturating_add(1);
        state.plugins = plugins;
    }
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
    let mut entries: Vec<PluginCatalogEntry> = serde_json::from_slice(&bounded).ok()?;
    // ADR-0140: a cache written by an earlier build may still list the retired stand-ins.
    for entry in &mut entries {
        entry.support = entry.backend.support_level();
    }
    apply_clap_catalog_policy(&mut entries);
    Some(entries)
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
                support: descriptor.plugin_id.backend.support_level(),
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
    apply_clap_catalog_policy(&mut entries);
    entries
}

/// Why a listed external CLAP cannot be used yet. Remove together with
/// `refuse_unhosted_clap_insertion` in the engine when #128 hosts external CLAPs.
const EXTERNAL_CLAP_UNAVAILABLE_REASON: &str =
    "External CLAP audio processing is not supported yet";

/// The product-catalog rules for CLAP entries, applied to fresh scans and to a
/// restored cache alike so both give the same list.
///
/// Reserved ids are dropped. Every other external CLAP is marked unavailable until
/// #128; `enabled` is the user's preference and is left alone.
fn apply_clap_catalog_policy(entries: &mut Vec<PluginCatalogEntry>) {
    entries.retain(|entry| {
        !entry
            .id
            .strip_prefix("clap:")
            .is_some_and(float_plugin::is_reserved_clap_id)
    });
    for entry in entries
        .iter_mut()
        .filter(|entry| entry.backend == BackendKind::Clap && entry.available)
    {
        entry.available = false;
        entry.availability_reason = Some(EXTERNAL_CLAP_UNAVAILABLE_REASON.to_owned());
    }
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
            support: BackendKind::Vst3.support_level(),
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

/// Shows each CLAP file that could not be inspected as a disabled, unavailable entry.
/// CLAP discovery is a single pass, so nothing here is carried over from an earlier scan.
fn append_clap_failures(plugins: &mut Vec<PluginCatalogEntry>, failures: &[PluginScanFailure]) {
    for failure in failures {
        plugins.push(PluginCatalogEntry {
            enabled: false,
            id: format!("clap:{}", failure.bundle.display()),
            backend: BackendKind::Clap,
            support: BackendKind::Clap.support_level(),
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

/// The CLAP counterpart of the VST3 partial-catalog message, if the CLAP pass was cut short.
fn clap_partial_message(discovery_complete: bool, uninspected: usize) -> Option<String> {
    if !discovery_complete {
        return Some("CLAP bundle discovery exceeded the scan deadline".to_owned());
    }
    (uninspected > 0).then(|| {
        format!(
            "partial plugin catalog: {uninspected} CLAP candidate{} not inspected before the scan deadline",
            if uninspected == 1 { " was" } else { "s were" }
        )
    })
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
    fn clap_wait_then_continuation_retains_request_ownership() {
        backend_wait_then_continuation_retains_request_ownership(BackendKind::Clap);
    }

    #[test]
    fn au_wait_then_continuation_retains_request_ownership() {
        backend_wait_then_continuation_retains_request_ownership(BackendKind::Au);
    }

    fn backend_wait_then_continuation_retains_request_ownership(backend: BackendKind) {
        let directory = tempfile::tempdir().unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let resume_rx = Mutex::new(resume_rx);
        let (pass_tx, pass_rx) = std::sync::mpsc::channel();
        let (report_tx, report_rx) = std::sync::mpsc::channel();
        let report_rx = Mutex::new(report_rx);
        let manager = PluginCatalogManager {
            test_backend_wait: Some(Arc::new(move |current| {
                if current == backend {
                    entered_tx.send(()).unwrap();
                    resume_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                }
            })),
            test_scan: Some(Arc::new(move || {
                pass_tx.send(()).unwrap();
                report_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
            })),
            ..Default::default()
        };
        manager.restore_cache(directory.path(), &[]).unwrap();
        let settings = crate::settings::PluginSettings::default();
        manager.start_scan(&settings).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        manager.lock_state().started =
            Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        let check = |pass| {
            let status = manager.snapshot().status;
            assert_eq!(status.phase, PluginScanPhase::TimedOut);
            assert!(status.worker_running);
            assert_eq!(status.scan_id, 1);
            assert_eq!(status.pass_index, pass);
            assert!(
                manager.start_scan(&settings).is_err(),
                "overlapping worker admitted at {backend:?}, pass {pass}"
            );
            assert!(
                acquire_catalog_scan_lock(
                    &directory.path().join("plugin-catalog.json"),
                    Duration::ZERO
                )
                .is_err()
            );
        };
        check(1);
        assert!(
            pass_rx.try_recv().is_err(),
            "VST3 began before backend returned"
        );
        resume_tx.send(()).unwrap();
        pass_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        report_tx
            .send(float_plugin::Vst3CatalogReport {
                uninspected: 1,
                timed_out: true,
                discovery_complete: true,
                ..Default::default()
            })
            .unwrap();
        pass_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        check(2);
        report_tx
            .send(float_plugin::Vst3CatalogReport {
                discovery_complete: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(wait_for_scan(&manager).phase, PluginScanPhase::Ready);
        assert_eq!(manager.snapshot().status.scan_id, 1);
        assert!(entered_rx.try_recv().is_err());
        assert!(pass_rx.try_recv().is_err());
    }

    /// Run alone: the cache override belongs to this test process, never the user.
    #[test]
    #[ignore = "requires SDK-enabled scanner/host and FLOAT_SCAN_ACCEPTANCE_BUNDLE; run alone with isolated HOME/cache"]
    fn uninspected_external_project_preserves_missing_state_then_reopens_after_continuation() {
        uninspected_external_project_state_roundtrip(false);
    }

    /// Run alone with the same real SDK fixture and private cache as the load-only case.
    #[test]
    #[ignore = "requires SDK-enabled scanner/host and FLOAT_SCAN_ACCEPTANCE_BUNDLE; run alone with isolated HOME/cache"]
    fn uninspected_external_project_manual_save_preserves_state_then_reopens_after_continuation() {
        uninspected_external_project_state_roundtrip(true);
    }

    fn uninspected_external_project_state_roundtrip(manual_save: bool) {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("vst3-cache");
        // The runner sets FLOAT_VST3_CACHE_DIR to a private empty directory.
        let cache = std::env::var_os("FLOAT_VST3_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or(cache);
        assert!(
            !cache.join("float-vst3-scan-cache.json").exists(),
            "run with an empty private cache"
        );
        assert!(float_plugin::use_vst3_cache_dir(cache.clone()));
        let bundle = PathBuf::from(
            std::env::var_os("FLOAT_SCAN_ACCEPTANCE_BUNDLE").expect("SDK fixture bundle required"),
        );
        assert!(bundle.is_dir());
        let descriptors = Vst3Backend.scan_in(std::slice::from_ref(&bundle), &cache);
        let descriptor = descriptors
            .iter()
            .find(|d| d.capability == float_plugin::PluginCapability::Effect)
            .expect("real SDK effect must scan")
            .clone();
        let plugin_id = format!("vst3:{}", descriptor.plugin_id.id);
        let _indexer = crate::loop_search::AdmissionGuard::new();
        let project_dir = std::env::var_os("FLOAT_SCAN_ACCEPTANCE_PROJECT")
            .map(PathBuf::from)
            .unwrap_or_else(|| directory.path().join("project"));
        assert!(
            !project_dir.exists(),
            "fixture output must be a new disposable path"
        );
        let options = crate::boot::BootOptions {
            project_dir,
            force_new: true,
            app_version: "scan-acceptance".into(),
            config_dir: directory.path().join("config"),
            work_root: directory.path().join("working"),
            audio: crate::runtime::AudioMode::Null,
            plugin_catalog: None,
        };
        let prompter = crate::boot::NonInteractivePrompter::default();
        let prepared = crate::boot::boot_runtime(&options, &prompter).unwrap();
        let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
        let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
        prepared
            .facade
            .apply_batch(float_core::Batch::new(
                "Prepare SDK dependency",
                vec![
                    float_core::Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: float_core::TrackKind::Audio,
                        name: "SDK dependency".into(),
                    }),
                    float_core::Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: plugin_id.clone(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();
        prepared.facade.save_project().unwrap();
        let expected = serde_json::to_value(prepared.facade.query_state().unwrap()).unwrap();
        prepared.facade.shutdown_sound_capture();
        prepared.runtime.close_session().unwrap();
        drop(prepared);
        fn durable_files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            fn visit(
                root: &Path,
                at: &Path,
                files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
            ) {
                for entry in std::fs::read_dir(at).unwrap() {
                    let path = entry.unwrap().path();
                    let relative = path.strip_prefix(root).unwrap();
                    // Session leases and automation discovery are transient, not song data.
                    if relative.starts_with("recovery")
                        || relative.starts_with(".floatdaw")
                        || relative.starts_with("gc")
                        || relative.starts_with("autosave")
                    {
                        continue;
                    }
                    if path.is_dir() {
                        visit(root, &path, files);
                    } else {
                        files.insert(relative.to_owned(), std::fs::read(&path).unwrap());
                    }
                }
            }
            let mut files = std::collections::BTreeMap::new();
            visit(root, root, &mut files);
            files
        }
        let before = durable_files(&options.project_dir);
        assert!(
            before
                .keys()
                .any(|p| p.to_string_lossy().contains("plugin")
                    || p.to_string_lossy().contains("state")),
            "saved external blob required"
        );
        assert!(before.contains_key(Path::new("history.jsonl")));
        std::fs::remove_file(cache.join("float-vst3-scan-cache.json")).unwrap();
        assert!(float_plugin::resolve_vst3_target(&descriptor.plugin_id.id).is_none());
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let resume_rx = Mutex::new(resume_rx);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let scan_cache = cache.clone();
        let manager = PluginCatalogManager {
            test_scan: Some(Arc::new(move || {
                let pass = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                entered_tx.send(pass).unwrap();
                resume_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(20))
                    .unwrap();
                if pass == 0 {
                    float_plugin::Vst3CatalogReport {
                        uninspected: 1,
                        timed_out: true,
                        discovery_complete: true,
                        ..Default::default()
                    }
                } else {
                    float_plugin::Vst3CatalogReport {
                        plugins: Vst3Backend.scan_in(std::slice::from_ref(&bundle), &scan_cache),
                        discovery_complete: true,
                        ..Default::default()
                    }
                }
            })),
            ..Default::default()
        };
        crate::discover_native_startup(&options.config_dir, Some(&manager), false);
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        resume_tx.send(()).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 1);
        manager.lock_state().started =
            Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        assert_eq!(manager.snapshot().status.phase, PluginScanPhase::TimedOut);
        let admission = AdmissionGuard::new();
        let options = crate::boot::BootOptions {
            force_new: false,
            plugin_catalog: Some(manager.clone()),
            ..options
        };
        let missing = crate::boot::boot_runtime(&options, &prompter).unwrap();
        let missing_state = serde_json::to_value(missing.facade.query_state().unwrap()).unwrap();
        let saved_track = expected["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["track_id"] == track.as_uuid().to_string())
            .unwrap();
        let missing_track = missing_state["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["track_id"] == track.as_uuid().to_string())
            .unwrap();
        assert_eq!(missing_track["effects"], saved_track["effects"]);
        assert_eq!(missing_state["revision"], expected["revision"]);
        assert_eq!(missing_track["plugin_health"][0]["status"], "unavailable");
        assert_eq!(
            missing_track["plugin_health"][0]["reason"],
            "plugin_unavailable"
        );
        assert_eq!(durable_files(&options.project_dir), before);
        let autosave = missing.facade.autosave(1).unwrap();
        let mut autosaved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&autosave).unwrap()).unwrap();
        let committed: serde_json::Value =
            serde_json::from_slice(&before[Path::new("project.json")]).unwrap();
        assert!(autosaved["tracks"].is_array());
        assert!(committed["tracks"].is_array());
        // Recovery generations add only their lineage to the ordinary project schema.
        assert!(
            autosaved
                .as_object_mut()
                .unwrap()
                .remove("recovery_base_manifest_hash")
                .is_some()
        );
        assert_eq!(
            autosaved, committed,
            "autosave must retain unresolved processor and opaque state reference"
        );
        assert_eq!(
            durable_files(&options.project_dir),
            before,
            "missing load/autosave must not overwrite project, history, or state blobs"
        );
        let before = if manual_save {
            let original: serde_json::Value =
                serde_json::from_slice(&before[Path::new("project.json")]).unwrap();
            let original_effect = &original["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == track.as_uuid().to_string())
                .unwrap()["chain"][0];
            let state_hash = original_effect["state_ref"]["hash"]
                .as_str()
                .expect("real SDK state reference required");
            let blob_path = PathBuf::from("blobs/plugin_state").join(state_hash);
            let original_blob = &before[&blob_path];
            assert!(!original_blob.is_empty(), "real SDK opaque state required");
            assert_eq!(saved_track["plugin_health"][0]["status"], "available");
            assert!(float_plugin::resolve_vst3_target(&descriptor.plugin_id.id).is_none());
            assert!(manager.snapshot().status.worker_running);
            // commands::save_project (GUI Save) calls this exact facade method after
            // flushing editor gestures; this fixture has no open native editors.
            assert_eq!(
                missing.facade.save_project().unwrap(),
                expected["revision"].as_u64().unwrap()
            );
            let saved = durable_files(&options.project_dir);
            let persisted: serde_json::Value =
                serde_json::from_slice(&saved[Path::new("project.json")]).unwrap();
            let saved_effect = &persisted["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == track.as_uuid().to_string())
                .unwrap()["chain"][0];
            assert_eq!(
                saved_effect["state_ref"], original_effect["state_ref"],
                "manual Save must preserve the unavailable effect's state_ref"
            );
            assert_eq!(saved[&blob_path], *original_blob, "opaque SDK state bytes");
            assert_eq!(persisted, original, "manual Save must preserve the song");
            assert_eq!(
                saved[Path::new("history.jsonl")],
                before[Path::new("history.jsonl")]
            );
            let after_save = serde_json::to_value(missing.facade.query_state().unwrap()).unwrap();
            assert_eq!(after_save["tracks"], missing_state["tracks"]);
            assert!(float_plugin::resolve_vst3_target(&descriptor.plugin_id.id).is_none());
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
            // Save may update manifests/backups. Subsequent checks bind to the
            // actual saved files, not to the pre-Save project's directory snapshot.
            saved
        } else {
            before
        };
        missing.facade.shutdown_sound_capture();
        missing.runtime.close_session().unwrap();
        drop(missing);
        resume_tx.send(()).unwrap();
        assert_eq!(wait_for_scan(&manager).phase, PluginScanPhase::Ready);
        assert!(
            manager
                .snapshot()
                .plugins
                .iter()
                .any(|p| p.id == plugin_id && p.available)
        );
        assert_eq!(
            durable_files(&options.project_dir),
            before,
            "catalog completion must not rewrite the song"
        );
        // Explicit user retry, through the same boot entry used by selected Hub/--project opens.
        let reopened = crate::boot::boot_runtime(&options, &prompter).unwrap();
        let mut observed = serde_json::to_value(reopened.facade.query_state().unwrap()).unwrap();
        assert_eq!(observed["revision"], expected["revision"]);
        let mut expected_tracks = expected["tracks"].clone();
        // NullBackend/native host scheduling can accumulate different underruns
        // across sessions; this runtime counter is not saved plugin/song state.
        // Keep health status/reason and every persistent field in the comparison.
        for tracks in [&mut observed["tracks"], &mut expected_tracks] {
            for track in tracks.as_array_mut().unwrap() {
                for health in track["plugin_health"].as_array_mut().unwrap() {
                    health.as_object_mut().unwrap().remove("underruns");
                }
            }
        }
        assert_eq!(observed["tracks"], expected_tracks);
        assert_eq!(durable_files(&options.project_dir), before);
        if manual_save {
            // Capture the now-available native processor again, proving the host
            // restored the opaque state rather than merely retaining a model ref.
            reopened.facade.save_project().unwrap();
            let recaptured = durable_files(&options.project_dir);
            assert_eq!(
                recaptured[Path::new("project.json")],
                before[Path::new("project.json")],
                "available SDK processor must recapture the original state_ref"
            );
            for (path, bytes) in &before {
                if path.starts_with("blobs/plugin_state") {
                    assert_eq!(recaptured[path], *bytes, "restored SDK state bytes");
                }
            }
        }
        assert_eq!(admission.count(), 0);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(manager.snapshot().status.scan_id, 1);
        reopened.facade.shutdown_sound_capture();
        reopened.runtime.close_session().unwrap();
        eprintln!(
            "SDK dependency: unavailable -> unchanged project/history/blob and autosave -> continued scan -> explicit Music reopen; 2 passes, scan_id=1"
        );
    }

    #[test]
    fn gui_startup_continuation_does_not_restart_or_mutate_an_open_builtin_project() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        let (called_tx, called_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let resume_rx = Mutex::new(resume_rx);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let manager = PluginCatalogManager {
            test_scan: Some(Arc::new(move || {
                let index = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                called_tx.send(index).unwrap();
                resume_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                let remaining = [89, 64, 0][index];
                float_plugin::Vst3CatalogReport {
                    plugins: (0..=index)
                        .map(|n| {
                            PluginDescriptor::effect(
                                float_plugin::PluginId {
                                    backend: BackendKind::Vst3,
                                    id: format!("gui-class-{n}"),
                                },
                                format!("GUI Class {n}"),
                            )
                        })
                        .collect(),
                    uninspected: remaining,
                    timed_out: remaining > 0,
                    discovery_complete: true,
                    ..Default::default()
                }
            })),
            ..Default::default()
        };
        let _indexer = crate::loop_search::AdmissionGuard::new();
        crate::discover_native_startup(&config, Some(&manager), false);
        assert_eq!(called_rx.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        let admission = AdmissionGuard::new();
        let options = crate::boot::BootOptions {
            project_dir: directory.path().join("project"),
            force_new: true,
            app_version: "scan-test".into(),
            config_dir: config,
            work_root: directory.path().join("working"),
            audio: crate::runtime::AudioMode::Null,
            plugin_catalog: Some(manager.clone()),
        };
        let prompter = crate::boot::NonInteractivePrompter {
            on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
            on_backup: crate::boot::BackupPolicy::Abort,
        };
        let booted = crate::boot::boot_runtime(&options, &prompter).unwrap();
        let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
        let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
        let builtin_state = float_plugin::PluginBackend::instantiate(
            &BuiltInBackend,
            &PluginId {
                backend: BackendKind::BuiltIn,
                id: "float.eq".into(),
            },
            48_000,
        )
        .unwrap()
        .save_state()
        .unwrap();
        let state_ref =
            float_persist::store_plugin_state(&options.project_dir, &builtin_state).unwrap();
        booted
            .facade
            .apply_batch(float_core::Batch::new(
                "Prepare a built-in project during scan",
                vec![
                    float_core::Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: float_core::TrackKind::Audio,
                        name: "Built-in project".into(),
                    }),
                    float_core::Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.eq".into(),
                        at: 0,
                    }),
                    float_core::Command::LoadPluginPreset(float_core::LoadPluginPreset {
                        instance,
                        preset_ref: state_ref.hash.clone(),
                        clear_parameter_overrides: true,
                    }),
                ],
            ))
            .unwrap();
        booted.facade.save_project().unwrap();
        let before = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        let project_before = std::fs::read(options.project_dir.join("project.json")).unwrap();
        let history_before =
            std::fs::read(options.project_dir.join("history.jsonl")).unwrap_or_default();
        for next in 1..3 {
            resume_tx.send(()).unwrap();
            assert_eq!(
                called_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                next
            );
        }
        resume_tx.send(()).unwrap();
        let status = wait_for_scan(&manager);
        let after = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        assert_eq!(status.phase, PluginScanPhase::Ready);
        assert_eq!(status.scan_id, 1);
        assert_eq!(manager.snapshot().plugins.len(), 3);
        assert_eq!(admission.count(), 0, "project open requested another scan");
        assert_eq!(before["revision"], after["revision"]);
        assert_eq!(before["tracks"], after["tracks"]);
        assert_eq!(
            std::fs::read(options.project_dir.join("project.json")).unwrap(),
            project_before
        );
        assert_eq!(
            std::fs::read(options.project_dir.join("history.jsonl")).unwrap_or_default(),
            history_before
        );
        assert_eq!(
            float_persist::load_plugin_state(&options.project_dir, &state_ref).unwrap(),
            builtin_state
        );
        booted.facade.shutdown_sound_capture();
        booted.runtime.close_session().unwrap();
        drop(booted);
        let options = crate::boot::BootOptions {
            force_new: false,
            ..options
        };
        let reopened = crate::boot::boot_runtime(&options, &prompter).unwrap();
        let reopened_state = serde_json::to_value(reopened.facade.query_state().unwrap()).unwrap();
        assert_eq!(reopened_state["revision"], after["revision"]);
        assert_eq!(reopened_state["tracks"], after["tracks"]);
        assert_eq!(
            admission.count(),
            0,
            "reopening a verified project requested another scan"
        );
        assert_eq!(manager.snapshot().status.scan_id, 1);
        reopened.facade.shutdown_sound_capture();
        reopened.runtime.close_session().unwrap();
    }

    #[test]
    fn pass_publications_keep_one_worker_lock_and_live_preferences_after_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let (called_tx, called_rx) = std::sync::mpsc::channel();
        let (report_tx, report_rx) = std::sync::mpsc::channel();
        let report_rx = Mutex::new(report_rx);
        let manager = PluginCatalogManager {
            test_scan: Some(Arc::new(move || {
                called_tx.send(()).unwrap();
                report_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
            })),
            ..Default::default()
        };
        manager.restore_cache(directory.path(), &[]).unwrap();
        let subscription = manager.subscribe();
        let settings = crate::settings::PluginSettings::default();
        assert_eq!(manager.start_scan(&settings).unwrap(), 1);
        called_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let descriptor = |id: &str| {
            PluginDescriptor::effect(
                float_plugin::PluginId {
                    backend: BackendKind::Vst3,
                    id: id.into(),
                },
                id,
            )
        };
        report_tx
            .send(float_plugin::Vst3CatalogReport {
                plugins: vec![descriptor("a")],
                timed_out: true,
                uninspected: 3,
                discovery_complete: true,
                ..Default::default()
            })
            .unwrap();
        called_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let first = manager.snapshot();
        assert_eq!(
            first
                .plugins
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["vst3:a"]
        );
        assert_eq!(
            read_catalog(&directory.path().join("plugin-catalog.json")).unwrap(),
            first.plugins
        );
        assert!(first.status.worker_running);
        assert_eq!(first.status.pass_index, 2);
        assert!(manager.start_scan(&settings).is_err());
        // The process lock is retained across passes, not reacquired per pass.
        assert!(
            acquire_catalog_scan_lock(
                &directory.path().join("plugin-catalog.json"),
                Duration::ZERO
            )
            .is_err()
        );
        manager.set_enabled("vst3:a", false).unwrap();
        manager.lock_state().started =
            Some(std::time::Instant::now() - SCAN_TIMEOUT - Duration::from_secs(1));
        assert_eq!(manager.snapshot().status.phase, PluginScanPhase::TimedOut);
        assert!(
            manager
                .start_scan(&settings)
                .unwrap_err()
                .contains("still running")
        );
        report_tx
            .send(float_plugin::Vst3CatalogReport {
                plugins: vec![descriptor("a"), descriptor("b")],
                timed_out: true,
                uninspected: 2,
                discovery_complete: true,
                ..Default::default()
            })
            .unwrap();
        called_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = manager.snapshot();
        assert_eq!(second.status.phase, PluginScanPhase::TimedOut);
        assert!(second.status.worker_running);
        assert_eq!(second.status.scan_id, 1);
        assert_eq!(second.status.pass_index, 3);
        assert!(second.status.catalog_revision > first.status.catalog_revision);
        assert!(
            !second
                .plugins
                .iter()
                .find(|p| p.id == "vst3:a")
                .unwrap()
                .enabled
        );
        assert_eq!(
            read_catalog(&directory.path().join("plugin-catalog.json")).unwrap(),
            second.plugins
        );
        subscription.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            subscription.latest_snapshot().unwrap().plugins,
            second.plugins
        );
        report_tx
            .send(float_plugin::Vst3CatalogReport {
                plugins: vec![descriptor("a"), descriptor("b"), descriptor("c")],
                discovery_complete: true,
                ..Default::default()
            })
            .unwrap();
        let until = std::time::Instant::now() + Duration::from_secs(2);
        while manager.snapshot().status.worker_running {
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        let final_snapshot = manager.snapshot();
        assert_eq!(final_snapshot.status.phase, PluginScanPhase::Ready);
        assert_eq!(final_snapshot.plugins.len(), 3);
        assert!(!final_snapshot.plugins[0].enabled);
        assert_eq!(
            read_catalog(&directory.path().join("plugin-catalog.json")).unwrap(),
            final_snapshot.plugins
        );
        assert!(called_rx.try_recv().is_err());
    }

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
    fn cached_catalog_recomputes_support_and_drops_retired_clap_stand_ins() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("plugin-catalog.json");
        let entry = |id: &str, backend: BackendKind, support: Option<&str>| {
            let mut entry = serde_json::to_value(PluginCatalogEntry {
                id: id.to_owned(),
                backend,
                support: float_plugin::PluginSupportLevel::Unsupported,
                name: id.to_owned(),
                role: PluginCapability::Effect,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            })
            .unwrap();
            match support {
                Some(support) => entry["support"] = support.into(),
                None => drop(entry.as_object_mut().unwrap().remove("support")),
            }
            entry
        };
        // A label written by another build, an entry from before the field
        // existed, and the stand-ins an earlier build advertised.
        let cached = serde_json::json!([
            entry(
                "builtin:float.eq",
                BackendKind::BuiltIn,
                Some("experimental")
            ),
            entry("clap:vendor.reverb", BackendKind::Clap, None),
            entry("clap:float.eq", BackendKind::Clap, Some("stable")),
            entry("clap:float.comp", BackendKind::Clap, None),
        ]);
        std::fs::write(&path, serde_json::to_vec(&cached).unwrap()).unwrap();

        let entries = read_catalog(&path).unwrap();
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["builtin:float.eq", "clap:vendor.reverb"]);
        for entry in &entries {
            assert_eq!(entry.support, entry.backend.support_level(), "{}", entry.id);
        }
    }

    fn clap_descriptor(id: &str, path: &str) -> PluginDescriptor {
        PluginDescriptor {
            plugin_id: float_plugin::PluginId {
                backend: BackendKind::Clap,
                id: id.to_owned(),
            },
            name: id.to_owned(),
            stereo_audio_effect: true,
            capability: PluginCapability::Effect,
            bundle_path: Some(PathBuf::from(path)),
        }
    }

    #[test]
    fn scanned_external_claps_are_listed_experimental_and_unavailable_but_reserved_ids_are_not_listed()
     {
        let scanned = vec![
            clap_descriptor("com.vendor.reverb", "/clap/Reverb.clap"),
            clap_descriptor("dev.floatdaw.self-eq", "/clap/FloatDSP.clap"),
            clap_descriptor("dev.floatdaw.self-comp", "/clap/FloatDSP.clap"),
            clap_descriptor("float.eq", "/clap/Legacy.clap"),
            clap_descriptor("float.comp", "/clap/Legacy.clap"),
        ];
        let entries = catalog_entries(scanned, &[]);
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["clap:com.vendor.reverb"]);
        let entry = &entries[0];
        assert_eq!(
            entry.support,
            float_plugin::PluginSupportLevel::Experimental
        );
        assert!(!entry.available);
        assert_eq!(
            entry.availability_reason.as_deref(),
            Some(EXTERNAL_CLAP_UNAVAILABLE_REASON)
        );
        assert!(
            entry.enabled,
            "the user's preference is not used to express availability"
        );
    }

    #[test]
    fn restored_cache_applies_the_same_clap_rules_as_a_fresh_scan() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("plugin-catalog.json");
        let fresh = catalog_entries(
            vec![
                clap_descriptor("com.vendor.reverb", "/clap/Reverb.clap"),
                clap_descriptor("dev.floatdaw.self-eq", "/clap/FloatDSP.clap"),
            ],
            &[],
        );
        // An older cache holds the same plug-in as available, plus the reserved ids.
        let mut cached = fresh.clone();
        cached[0].available = true;
        cached[0].availability_reason = None;
        for id in [
            "clap:dev.floatdaw.self-eq",
            "clap:dev.floatdaw.self-comp",
            "clap:float.eq",
            "clap:float.comp",
        ] {
            let mut reserved = cached[0].clone();
            reserved.id = id.to_owned();
            cached.push(reserved);
        }
        std::fs::write(&path, serde_json::to_vec(&cached).unwrap()).unwrap();
        assert_eq!(read_catalog(&path).unwrap(), fresh);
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
            support: BackendKind::Vst3.support_level(),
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
                support: BackendKind::Vst3.support_level(),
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

    fn scripted_scan(
        remaining: Vec<usize>,
    ) -> (PluginCatalogManager, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let manager = PluginCatalogManager {
            test_scan: Some(Arc::new(move || {
                let index = counter.fetch_add(1, Ordering::SeqCst);
                let left = remaining[index.min(remaining.len() - 1)];
                float_plugin::Vst3CatalogReport {
                    plugins: (0..=index)
                        .map(|n| {
                            PluginDescriptor::effect(
                                float_plugin::PluginId {
                                    backend: BackendKind::Vst3,
                                    id: format!("class-{n}"),
                                },
                                format!("Class {n}"),
                            )
                        })
                        .collect(),
                    timed_out: left > 0,
                    uninspected: left,
                    discovery_complete: true,
                    ..Default::default()
                }
            })),
            ..Default::default()
        };
        (manager, calls)
    }

    fn wait_for_scan(manager: &PluginCatalogManager) -> PluginScanStatus {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let status = manager.snapshot().status;
            if !status.worker_running {
                return status;
            }
            assert!(std::time::Instant::now() < deadline, "scan did not finish");
            std::thread::yield_now();
        }
    }

    #[test]
    fn continuation_recovers_three_passes() {
        let (manager, calls) = scripted_scan(vec![89, 64, 0]);
        manager
            .start_scan(&crate::settings::PluginSettings::default())
            .unwrap();
        let status = wait_for_scan(&manager);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(status.phase, PluginScanPhase::Ready);
        assert_eq!(
            manager
                .snapshot()
                .plugins
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["vst3:class-0", "vst3:class-1", "vst3:class-2"]
        );
    }

    #[test]
    fn continuation_stops_after_equal_counts() {
        let (manager, calls) = scripted_scan(vec![3, 3]);
        manager
            .start_scan(&crate::settings::PluginSettings::default())
            .unwrap();
        let status = wait_for_scan(&manager);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(status.phase, PluginScanPhase::TimedOut);
        assert_eq!(status.stop_reason, Some(PluginScanStopReason::NoProgress));
        assert_eq!(status.remaining_bundles, Some(3));
    }

    #[test]
    fn continuation_stops_after_progress_then_equal() {
        let (manager, calls) = scripted_scan(vec![3, 2, 2]);
        manager
            .start_scan(&crate::settings::PluginSettings::default())
            .unwrap();
        let status = wait_for_scan(&manager);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(status.phase, PluginScanPhase::TimedOut);
        assert_eq!(status.stop_reason, Some(PluginScanStopReason::NoProgress));
        assert_eq!(status.remaining_bundles, Some(2));
    }

    #[test]
    fn continuation_stops_when_discovery_is_incomplete() {
        let manager = PluginCatalogManager {
            test_scan: Some(Arc::new(|| float_plugin::Vst3CatalogReport {
                timed_out: true,
                uninspected: 1,
                discovery_complete: false,
                ..Default::default()
            })),
            ..Default::default()
        };
        manager
            .start_scan(&crate::settings::PluginSettings::default())
            .unwrap();
        let status = wait_for_scan(&manager);
        assert_eq!(status.pass_index, 1);
        assert_eq!(status.remaining_bundles, None);
        assert_eq!(
            status.stop_reason,
            Some(PluginScanStopReason::DiscoveryTimeout)
        );
    }

    #[test]
    fn a_clap_scan_cut_short_by_its_budget_leaves_the_catalog_timed_out_not_ready() {
        let run = |clap: float_plugin::ClapCatalogReport| {
            let manager = PluginCatalogManager {
                test_scan: Some(Arc::new(|| float_plugin::Vst3CatalogReport {
                    discovery_complete: true,
                    ..Default::default()
                })),
                test_clap_scan: Some(Arc::new(move || clap.clone())),
                ..Default::default()
            };
            manager
                .start_scan(&crate::settings::PluginSettings::default())
                .unwrap();
            wait_for_scan(&manager)
        };
        // A complete CLAP pass still ends Ready.
        let complete = run(float_plugin::ClapCatalogReport {
            discovery_complete: true,
            ..Default::default()
        });
        assert_eq!(complete.phase, PluginScanPhase::Ready);
        assert_eq!(complete.error, None);
        // Candidates left uninspected: the phase, message and remaining count say so.
        let partial = run(float_plugin::ClapCatalogReport {
            timed_out: true,
            uninspected: 3,
            discovery_complete: true,
            ..Default::default()
        });
        assert_eq!(partial.phase, PluginScanPhase::TimedOut);
        assert_eq!(partial.remaining_bundles, Some(3));
        assert_eq!(partial.stop_reason, Some(PluginScanStopReason::NoProgress));
        assert_eq!(
            partial.error.as_deref(),
            Some(
                "partial plugin catalog: 3 CLAP candidates were not inspected before the scan deadline"
            )
        );
        // The search itself ran out of time: the count means nothing, as for VST3.
        let incomplete = run(float_plugin::ClapCatalogReport {
            timed_out: true,
            uninspected: 1,
            discovery_complete: false,
            ..Default::default()
        });
        assert_eq!(incomplete.phase, PluginScanPhase::TimedOut);
        assert_eq!(
            incomplete.stop_reason,
            Some(PluginScanStopReason::DiscoveryTimeout)
        );
        assert_eq!(
            incomplete.error.as_deref(),
            Some("CLAP bundle discovery exceeded the scan deadline")
        );
    }

    #[test]
    fn catalog_revision_tracks_same_size_replacements_and_enablement() {
        let manager = PluginCatalogManager::default();
        let entry = |id: &str| PluginCatalogEntry {
            id: id.into(),
            backend: BackendKind::BuiltIn,
            support: BackendKind::BuiltIn.support_level(),
            name: id.into(),
            role: PluginCapability::Effect,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: None,
        };
        manager.publish_test_catalog(vec![entry("first")]);
        let first = manager.snapshot().status.catalog_revision;
        manager.publish_test_catalog(vec![entry("second")]);
        let second = manager.snapshot().status.catalog_revision;
        assert!(second > first);
        manager.set_enabled("second", false).unwrap();
        assert!(manager.snapshot().status.catalog_revision > second);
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
                support: BackendKind::Vst3.support_level(),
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
                support: BackendKind::Vst3.support_level(),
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
                support: BackendKind::Vst3.support_level(),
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
            support: BackendKind::Vst3.support_level(),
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
