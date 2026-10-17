//! A bounded background queue for learning audible, saved instrument states.

use crate::plugin_catalog::PluginCatalogManager;
use crate::plugin_sound_library::{self, CaptureInput, ProbeInfo};
use float_core::{PluginBackendKind, Project, StateBlobRef};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Progress {
    pending: usize,
    active: bool,
    completed: usize,
    failed: usize,
    embedding_unavailable: usize,
}

struct Job {
    source: Source,
    plugin: float_core::PluginId,
    name: String,
    bundle_path: Option<PathBuf>,
    key: String,
}

enum Source {
    Saved {
        project_dir: PathBuf,
        state_ref: StateBlobRef,
    },
    Captured {
        sound_id: String,
        state_hash: String,
    },
}

/// One worker per open runtime; it never retains the live façade or audio graph.
pub(crate) struct SoundCaptureWorker {
    sender: mpsc::SyncSender<Option<Job>>,
    seen: Arc<Mutex<HashSet<String>>>,
    progress: Arc<Mutex<Progress>>,
    cancelled: Arc<AtomicBool>,
    catalog: PluginCatalogManager,
    save_lock: Arc<Mutex<()>>,
    config_dir: PathBuf,
}

impl SoundCaptureWorker {
    pub(crate) fn new(
        config_dir: PathBuf,
        catalog: PluginCatalogManager,
        save_lock: Arc<Mutex<()>>,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Option<Job>>(32);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let seen = Arc::new(Mutex::new(HashSet::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_config_dir = config_dir.clone();
        let worker_progress = Arc::clone(&progress);
        let worker_seen = Arc::clone(&seen);
        let worker_cancelled = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name("float-sound-library".to_owned())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    let Some(job) = job else {
                        break;
                    };
                    if worker_cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    {
                        let mut status = worker_progress.lock().unwrap_or_else(|e| e.into_inner());
                        status.pending = status.pending.saturating_sub(1);
                        status.active = true;
                    }
                    let result = capture(&config_dir, &job, &worker_cancelled);
                    if result.is_err() {
                        worker_seen
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&job.key);
                    }
                    let mut status = worker_progress.lock().unwrap_or_else(|e| e.into_inner());
                    status.active = false;
                    match result {
                        Ok(embedded) => {
                            status.completed += 1;
                            status.embedding_unavailable += usize::from(!embedded);
                        }
                        Err(()) => {
                            status.failed += 1;
                            // Failed captures can be retried by the next explicit save.
                        }
                    }
                }
            })?;
        Ok(Self {
            sender,
            seen,
            progress,
            cancelled,
            catalog,
            save_lock,
            config_dir: worker_config_dir,
        })
    }

    pub(crate) fn enqueue(&self, project_dir: PathBuf, project: &Project) {
        self.enqueue_instances(project_dir, project, &[]);
    }

    /// Enqueues exact committed state blobs for instances changed by a preset load.
    ///
    /// An empty selection means all eligible instruments.
    pub(crate) fn enqueue_instances(
        &self,
        project_dir: PathBuf,
        project: &Project,
        instances: &[float_core::InstanceId],
    ) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let selected = instances.iter().copied().collect::<HashSet<_>>();
        let catalog = self.catalog.snapshot();
        for track in project.tracks() {
            for effect in track.chain() {
                if !selected.is_empty() && !selected.contains(&effect.id()) {
                    continue;
                }
                if !matches!(
                    effect.plugin_id().backend,
                    PluginBackendKind::Vst3 | PluginBackendKind::Au
                ) {
                    continue;
                }
                let Some(state_ref) = effect.state_ref().cloned() else {
                    continue;
                };
                let qualified = crate::agent_music_operations::qualified_id(effect.plugin_id());
                let Some(entry) = canonical_catalog_entry(
                    &qualified,
                    effect.plugin_id().backend,
                    &catalog.plugins,
                ) else {
                    continue;
                };
                // A generator that needs scheduled files/text is not a MIDI sound.
                if qualified.starts_with("au:augn:") {
                    continue;
                }
                let canonical_id = entry.id.clone();
                let key = plugin_sound_library::capture_id(
                    &canonical_id,
                    &state_ref.hash,
                    float_engine::PLUGIN_SOUND_PROBE_VERSION,
                );
                let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
                if !seen.insert(key.clone()) {
                    continue;
                }
                let job = Job {
                    source: Source::Saved {
                        project_dir: project_dir.clone(),
                        state_ref,
                    },
                    plugin: plugin_id_from_entry(effect.plugin_id().backend, entry),
                    name: entry.name.clone(),
                    bundle_path: entry.bundle_path.clone(),
                    key: key.clone(),
                };
                // Count before sending so a fast receiver cannot underflow progress.
                let mut status = self.progress.lock().unwrap_or_else(|e| e.into_inner());
                status.pending += 1;
                if self.sender.try_send(Some(job)).is_err() {
                    status.pending -= 1;
                    seen.remove(&key);
                }
            }
        }
    }

    pub(crate) fn enqueue_native(
        &self,
        plugin: float_core::PluginId,
        editor: float_engine::NativePluginEditor,
        transport: float_engine::TransportControl,
    ) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let qualified = crate::agent_music_operations::qualified_id(&plugin);
        if qualified.starts_with("au:augn:") {
            return;
        }
        let catalog = self.catalog.snapshot();
        let Some(entry) = canonical_catalog_entry(&qualified, plugin.backend, &catalog.plugins)
        else {
            return;
        };
        let plugin = plugin_id_from_entry(plugin.backend, entry);
        let state = {
            let _save = match self.save_lock.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            if self.cancelled.load(Ordering::Acquire) {
                return;
            }
            match editor.capture_sound_library_state(&transport) {
                Ok(state) => state,
                Err(_) => return,
            }
        };
        CaptureQueue {
            sender: &self.sender,
            progress: &self.progress,
            seen: &self.seen,
            config_dir: &self.config_dir,
        }
        .publish_native_snapshot(
            plugin,
            entry.name.clone(),
            entry.bundle_path.clone(),
            state,
        );
    }

    pub(crate) fn status(&self) -> Value {
        let status = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        json!({"enabled":true,"pending":status.pending,"active":status.active,
            "completed":status.completed,"failed":status.failed,
            "embedding_unavailable":status.embedding_unavailable,
            "cancelled":self.cancelled.load(Ordering::Acquire)})
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.sender.try_send(None);
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            let active = self
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active;
            if !active {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Reports whether shutdown has disabled new capture jobs.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for SoundCaptureWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn capture(config_dir: &std::path::Path, job: &Job, cancelled: &AtomicBool) -> Result<bool, ()> {
    let state = match &job.source {
        Source::Saved {
            project_dir,
            state_ref,
        } => float_persist::load_plugin_state(project_dir, state_ref).map_err(|_| ())?,
        Source::Captured {
            sound_id,
            state_hash,
        } => plugin_sound_library::load_captured_state(config_dir, sound_id, state_hash)
            .map_err(|_| ())?,
    };
    let (sound_id, mut input) =
        capture_input(&job.plugin, &job.name, job.bundle_path.as_deref(), state);
    if matches!(&job.source, Source::Saved { .. })
        && !plugin_sound_library::is_ready(config_dir, &sound_id)
    {
        plugin_sound_library::store_captured_sound(config_dir, input.clone()).map_err(|_| ())?;
    }
    if !plugin_sound_library::is_ready(config_dir, &sound_id) {
        if cancelled.load(Ordering::Acquire) {
            return Err(());
        }
        match float_engine::render_plugin_sound_probe(&job.plugin, &input.state, cancelled) {
            Ok(probe) => {
                // A vendor's teardown can hang after a fully rendered audition.
                // Preserve that usable audio and report cleanup separately; it
                // does not invalidate the restored state or completed samples.
                input.probe.status = "ready".to_owned();
                input.probe.conditions["shutdown"] = json!({
                    "graceful": probe.graceful_shutdown,
                    "warning": (!probe.graceful_shutdown).then_some("forced_cleanup")
                });
                input.analysis = serde_json::to_value(float_dsp::analyze_interleaved(
                    &probe.samples,
                    2,
                    float_engine::PLUGIN_SOUND_PROBE_RATE,
                    float_dsp::AnalysisKind::Full,
                ))
                .map_err(|_| ())?;
                input.analysis["peak"] = json!(
                    probe
                        .samples
                        .iter()
                        .copied()
                        .map(f32::abs)
                        .fold(0.0_f32, f32::max)
                );
                input.analysis["rms"] = json!(
                    (probe
                        .samples
                        .iter()
                        .map(|value| f64::from(*value).powi(2))
                        .sum::<f64>()
                        / probe.samples.len().max(1) as f64)
                        .sqrt()
                );
                input.audio = probe.samples;
            }
            Err(error) => {
                input.probe.status = "unavailable".to_owned();
                input.probe.error_class = Some(
                    match error {
                        float_engine::PluginSoundProbeError::Unavailable => "plugin_unavailable",
                        float_engine::PluginSoundProbeError::StateRestore => "state_restore_failed",
                        float_engine::PluginSoundProbeError::NotInstrument => "not_midi_instrument",
                        float_engine::PluginSoundProbeError::Cancelled => "cancelled",
                        float_engine::PluginSoundProbeError::Processing => {
                            "probe_processing_failed"
                        }
                    }
                    .to_owned(),
                );
            }
        }
        let stored =
            plugin_sound_library::store_captured_sound(config_dir, input).map_err(|_| ())?;
        if !stored.ready {
            return Err(());
        }
    }
    if cancelled.load(Ordering::Acquire) {
        return Ok(false);
    }
    if plugin_sound_library::is_ready(config_dir, &sound_id)
        && crate::sound_embedding::active_audio_space_for(config_dir).is_ok_and(|space| {
            plugin_sound_library::has_embedding_for_space(config_dir, &sound_id, &space)
        })
    {
        return Ok(true);
    }
    let Some((path, source_preview_hash)) =
        plugin_sound_library::preview_snapshot(config_dir, &sound_id)
    else {
        return Err(());
    };
    match crate::sound_embedding::embed_audio_cancellable_for(config_dir, &path, cancelled) {
        Ok(vector) => {
            if cancelled.load(Ordering::Acquire) {
                return Ok(false);
            }
            plugin_sound_library::update_embedding(
                config_dir,
                &sound_id,
                &source_preview_hash,
                vector,
            )
            .map_err(|_| ())?;
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

fn capture_input(
    plugin: &float_core::PluginId,
    name: &str,
    bundle_path: Option<&std::path::Path>,
    state: Vec<u8>,
) -> (String, CaptureInput) {
    let plugin_id = crate::agent_music_operations::qualified_id(plugin);
    let sound_id = plugin_sound_library::capture_id(
        &plugin_id,
        blake3::hash(&state).to_hex().as_str(),
        float_engine::PLUGIN_SOUND_PROBE_VERSION,
    );
    let (plugin_version, vendor) = bundle_path
        .and_then(read_bundle_metadata)
        .unwrap_or((None, None));
    let input = CaptureInput {
        plugin_id,
        plugin_name: name.to_owned(),
        vendor,
        format: match plugin.backend {
            PluginBackendKind::Au => "au",
            _ => "vst3",
        }
        .to_owned(),
        plugin_version,
        sound_name: None,
        state,
        audio: Vec::new(),
        sample_rate: float_engine::PLUGIN_SOUND_PROBE_RATE,
        channels: 2,
        probe: ProbeInfo {
            version: float_engine::PLUGIN_SOUND_PROBE_VERSION.to_owned(),
            conditions: json!({"sample_rate":48000,"channels":2,"block_frames":256,
                "tempo_bpm":120,"duration_seconds":12,"warmup_seconds":5,
                "processing_mode":"realtime-stepped","signal":"dry-main-output",
                "notes":float_engine::plugin_sound_probe_notes(),"seed":"vendor-controlled"}),
            status: "needs_probe".to_owned(),
            error_class: None,
        },
        analysis: Value::Null,
        embedding: None,
    };
    (sound_id, input)
}

struct CaptureQueue<'a> {
    sender: &'a mpsc::SyncSender<Option<Job>>,
    progress: &'a Mutex<Progress>,
    seen: &'a Mutex<HashSet<String>>,
    config_dir: &'a std::path::Path,
}

impl CaptureQueue<'_> {
    fn publish_native_snapshot(
        &self,
        plugin: float_core::PluginId,
        name: String,
        bundle_path: Option<PathBuf>,
        state: Vec<u8>,
    ) -> bool {
        let (sound_id, input) = capture_input(&plugin, &name, bundle_path.as_deref(), state);
        let state_hash = blake3::hash(&input.state).to_hex().to_string();
        // Publish state before checking the content-keyed probe deduplication set.
        if plugin_sound_library::load_captured_state(self.config_dir, &sound_id, &state_hash)
            .is_err()
            && plugin_sound_library::store_captured_sound(self.config_dir, input).is_err()
        {
            return false;
        }
        let key = sound_id.clone();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.insert(key.clone()) {
            return false;
        }
        drop(seen);
        let job = Job {
            source: Source::Captured {
                sound_id,
                state_hash,
            },
            plugin,
            name,
            bundle_path,
            key: key.clone(),
        };
        let mut status = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        status.pending += 1;
        if self.sender.try_send(Some(job)).is_err() {
            status.pending -= 1;
            drop(status);
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            false
        } else {
            true
        }
    }
}

fn canonical_catalog_entry<'a>(
    qualified_id: &str,
    backend: PluginBackendKind,
    catalog: &'a [crate::plugin_catalog::PluginCatalogEntry],
) -> Option<&'a crate::plugin_catalog::PluginCatalogEntry> {
    let canonical = if backend == PluginBackendKind::Vst3 {
        crate::agent_plugin_presets::canonical_plugin_id(qualified_id, catalog).ok()?
    } else {
        qualified_id.to_owned()
    };
    catalog.iter().find(|entry| {
        let id_matches = if backend == PluginBackendKind::Vst3 {
            entry.id.eq_ignore_ascii_case(&canonical)
        } else {
            entry.id == canonical
        };
        id_matches
            && entry.available
            && entry.enabled
            && entry.role == float_plugin::PluginCapability::Instrument
    })
}

fn plugin_id_from_entry(
    backend: PluginBackendKind,
    entry: &crate::plugin_catalog::PluginCatalogEntry,
) -> float_core::PluginId {
    let prefix = match backend {
        PluginBackendKind::Vst3 => "vst3:",
        PluginBackendKind::Au => "au:",
        _ => "",
    };
    float_core::PluginId {
        backend,
        id: entry
            .id
            .strip_prefix(prefix)
            .unwrap_or(&entry.id)
            .to_owned(),
    }
}

fn read_bundle_metadata(bundle: &std::path::Path) -> Option<(Option<String>, Option<String>)> {
    let info = bundle.join("Contents/Info.plist");
    let plist::Value::Dictionary(values) = plist::Value::from_file(info).ok()? else {
        return None;
    };
    let string_for = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| values.get(key).and_then(plist::Value::as_string))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let version =
        string_for(&["CFBundleShortVersionString"]).or_else(|| string_for(&["CFBundleVersion"]));
    let vendor = string_for(&["manufacturer", "Manufacturer", "vendor", "Vendor"]);
    Some((version, vendor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_state_is_published_before_queue_full_can_drop_probe_job() {
        let config_dir = tempfile::tempdir().unwrap();
        let (sender, _receiver) = mpsc::sync_channel(1);
        sender.try_send(None).unwrap();
        let progress = Mutex::new(Progress::default());
        let seen = Mutex::new(HashSet::new());
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:test:vend".into(),
        };
        let mut live_state = vec![1, 2, 3, 4];
        let captured_state = live_state.clone();

        let queued = CaptureQueue {
            sender: &sender,
            progress: &progress,
            seen: &seen,
            config_dir: config_dir.path(),
        }
        .publish_native_snapshot(
            plugin,
            "Test AU".to_owned(),
            None,
            captured_state.clone(),
        );
        live_state[0] = 99;

        assert!(!queued);
        assert_eq!(progress.lock().unwrap().pending, 0);
        assert!(seen.lock().unwrap().is_empty());
        let sound_id = plugin_sound_library::capture_id(
            "au:aufx:test:vend",
            blake3::hash(&captured_state).to_hex().as_str(),
            float_engine::PLUGIN_SOUND_PROBE_VERSION,
        );
        let state_hash = blake3::hash(&captured_state).to_hex().to_string();
        assert_eq!(
            plugin_sound_library::load_captured_state(config_dir.path(), &sound_id, &state_hash)
                .unwrap(),
            captured_state
        );
        assert_eq!(live_state[0], 99);
    }

    #[test]
    fn successive_native_states_from_one_instance_are_saved_and_deduped_by_content() {
        let config_dir = tempfile::tempdir().unwrap();
        let (sender, receiver) = mpsc::sync_channel(4);
        let progress = Mutex::new(Progress::default());
        let seen = Mutex::new(HashSet::new());
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:test:vend".into(),
        };
        let queue = CaptureQueue {
            sender: &sender,
            progress: &progress,
            seen: &seen,
            config_dir: config_dir.path(),
        };
        let state_a = vec![1, 2, 3, 4];
        let state_b = vec![4, 3, 2, 1];

        assert!(queue.publish_native_snapshot(
            plugin.clone(),
            "Test AU".to_owned(),
            None,
            state_a.clone(),
        ));
        assert!(queue.publish_native_snapshot(
            plugin.clone(),
            "Test AU".to_owned(),
            None,
            state_b.clone(),
        ));
        assert!(!queue.publish_native_snapshot(
            plugin,
            "Test AU".to_owned(),
            None,
            state_a.clone(),
        ));

        let sound_id = |state: &[u8]| {
            plugin_sound_library::capture_id(
                "au:aufx:test:vend",
                blake3::hash(state).to_hex().as_str(),
                float_engine::PLUGIN_SOUND_PROBE_VERSION,
            )
        };
        for state in [&state_a, &state_b] {
            let id = sound_id(state);
            let hash = blake3::hash(state).to_hex().to_string();
            assert_eq!(
                plugin_sound_library::load_captured_state(config_dir.path(), &id, &hash).unwrap(),
                *state
            );
        }
        assert_eq!(receiver.try_iter().count(), 2);
        assert_eq!(progress.lock().unwrap().pending, 2);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    fn fixture() -> crate::plugin_catalog::PluginCatalogEntry {
        crate::plugin_catalog::PluginCatalogEntry {
            id: "vst3:5653544E694B386B6F6E74616B742038".into(),
            backend: float_plugin::BackendKind::Vst3,
            name: "Kontakt 8".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: Some(PathBuf::from("/Library/Audio/Plug-Ins/VST3/Kontakt.vst3")),
        }
    }

    #[test]
    fn vst3_capture_resolves_bundle_ids_and_class_id_case_to_catalog_identity() {
        let entry = fixture();
        let catalog = [entry.clone()];
        assert_eq!(
            canonical_catalog_entry(
                "vst3:/Library/Audio/Plug-Ins/VST3/Kontakt.vst3",
                PluginBackendKind::Vst3,
                &catalog,
            )
            .map(|resolved| resolved.id.as_str()),
            Some(entry.id.as_str())
        );
        assert_eq!(
            canonical_catalog_entry(&entry.id.to_lowercase(), PluginBackendKind::Vst3, &catalog,)
                .map(|resolved| resolved.id.as_str()),
            Some(entry.id.as_str())
        );
        assert_eq!(
            plugin_id_from_entry(PluginBackendKind::Vst3, &entry).id,
            "5653544E694B386B6F6E74616B742038"
        );
    }
}
