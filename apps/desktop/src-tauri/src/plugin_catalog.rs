//! Projectless plug-in catalog and isolated, non-RT discovery lifecycle.

use float_plugin::{
    AuBackend, BackendKind, BuiltInBackend, ClapBackend, PluginBackend, PluginCapability,
    PluginDescriptor, Vst3Backend,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SCAN_TIMEOUT: Duration = Duration::from_secs(30);

/// A catalog entry exposed to the projectless shell.
#[derive(Clone, Debug, Serialize)]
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
#[derive(Clone, Debug, Serialize)]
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

/// Progress and failure information for plug-in discovery.
#[derive(Clone, Debug, Serialize)]
pub struct PluginScanStatus {
    /// Current lifecycle phase.
    pub phase: PluginScanPhase,
    /// Monotonic scan identifier.
    pub scan_id: u64,
    /// Number of descriptors discovered so far.
    pub discovered: usize,
    /// Failure or timeout detail safe for the UI.
    pub error: Option<String>,
}

/// Projectless catalog snapshot.
#[derive(Clone, Debug, Serialize)]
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
}

/// Thread-safe manager for app-level plug-in discovery and preferences.
#[derive(Clone, Default)]
pub struct PluginCatalogManager {
    state: Arc<Mutex<CatalogState>>,
}

impl Default for CatalogState {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            status: PluginScanStatus {
                phase: PluginScanPhase::Idle,
                scan_id: 0,
                discovered: 0,
                error: None,
            },
            started: None,
        }
    }
}

impl PluginCatalogManager {
    /// Returns the current catalog and bounded scan status.
    pub fn snapshot(&self) -> PluginCatalogSnapshot {
        let mut state = self.state.lock().expect("plugin catalog lock poisoned");
        if matches!(state.status.phase, PluginScanPhase::Scanning)
            && state
                .started
                .is_some_and(|started| started.elapsed() >= SCAN_TIMEOUT)
        {
            state.status.phase = PluginScanPhase::TimedOut;
            state.status.error = Some("plugin scan exceeded 30 seconds".to_owned());
        }
        PluginCatalogSnapshot {
            plugins: state.plugins.clone(),
            status: state.status.clone(),
        }
    }

    /// Starts one non-RT background scan, rejecting overlapping requests.
    pub fn start_scan(&self, settings: &crate::settings::PluginSettings) -> Result<u64, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "plugin catalog unavailable")?;
        if state.started.is_some() {
            return Err("a plugin scan is already running".to_owned());
        }
        state.status.scan_id = state.status.scan_id.saturating_add(1);
        let scan_id = state.status.scan_id;
        state.status.phase = PluginScanPhase::Scanning;
        state.status.discovered = 0;
        state.status.error = None;
        state.started = Some(std::time::Instant::now());
        let manager = self.clone();
        let vst3_paths = settings.vst3_paths.clone();
        let clap_paths = settings.clap_paths.clone();
        let disabled = settings.disabled.clone();
        std::thread::Builder::new()
            .name("float-plugin-scan".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    let mut descriptors = BuiltInBackend.scan(&[]);
                    descriptors.extend(ClapBackend.scan(&clap_paths));
                    descriptors.extend(Vst3Backend.scan(&vst3_paths));
                    descriptors.extend(AuBackend.scan_detailed()?);
                    Ok::<_, String>(catalog_entries(descriptors, &disabled))
                });
                let Ok(mut state) = manager.state.lock() else {
                    return;
                };
                if state.status.scan_id != scan_id {
                    return;
                }
                if !matches!(state.status.phase, PluginScanPhase::Scanning) {
                    state.started = None;
                    return;
                }
                match result {
                    Ok(Ok(plugins)) => {
                        state.status.phase = PluginScanPhase::Ready;
                        state.status.discovered = plugins.len();
                        state.plugins = plugins;
                    }
                    Ok(Err(error)) => {
                        state.status.phase = PluginScanPhase::Failed;
                        state.status.error = Some(error);
                        state.started = None;
                    }
                    Err(_) => {
                        state.status.phase = PluginScanPhase::Failed;
                        state.status.error =
                            Some("plugin scanner terminated unexpectedly".to_owned());
                    }
                }
                state.started = None;
            })
            .map_err(|error| {
                state.started = None;
                state.status.phase = PluginScanPhase::Failed;
                state.status.error = Some(format!("could not start plugin scanner: {error}"));
                format!("could not start plugin scanner: {error}")
            })?;
        Ok(scan_id)
    }

    /// Updates enablement for one stable identifier in the in-memory catalog.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "plugin catalog unavailable")?;
        let Some(entry) = state.plugins.iter_mut().find(|entry| entry.id == id) else {
            return Err("plugin is not present in the catalog".to_owned());
        };
        entry.enabled = enabled;
        Ok(())
    }

    /// Applies persisted disabled identifiers to an already loaded catalog.
    pub fn apply_disabled(&self, disabled: &[String]) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "plugin catalog unavailable")?;
        for entry in &mut state.plugins {
            entry.enabled = !disabled.iter().any(|id| id == &entry.id);
        }
        Ok(())
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use float_plugin::PluginId;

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
}
