//! A background queue for learning audible, saved instrument states.
//!
//! The backlog stores state references and small plug-in metadata only; state blobs and rendered
//! previews remain on disk. A single worker drains the queue without blocking startup scans.

use crate::plugin_catalog::PluginCatalogManager;
use crate::plugin_sound_library::{self, CaptureInput, ProbeInfo};
use float_core::{PluginBackendKind, Project, StateBlobRef};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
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
    sound_name: Option<String>,
    bundle_path: Option<PathBuf>,
    key: String,
    resolve_alias: Option<String>,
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
    wake: mpsc::SyncSender<()>,
    queue: Arc<Mutex<VecDeque<Job>>>,
    seen: Arc<Mutex<HashSet<String>>>,
    completed_keys: Arc<Mutex<VecDeque<String>>>,
    progress: Arc<Mutex<Progress>>,
    cancelled: Arc<AtomicBool>,
    catalog: PluginCatalogManager,
    save_lock: Arc<Mutex<()>>,
    config_dir: PathBuf,
    /// Counts catalog notifications the catalog watcher has fully handled.
    #[cfg(test)]
    catalog_signals_handled: std::sync::atomic::AtomicU64,
}

impl SoundCaptureWorker {
    pub(crate) fn new(
        config_dir: PathBuf,
        catalog: PluginCatalogManager,
        save_lock: Arc<Mutex<()>>,
    ) -> std::io::Result<Self> {
        let (wake, receiver) = mpsc::sync_channel::<()>(1);
        let queue = Arc::new(Mutex::new(VecDeque::<Job>::new()));
        let progress = Arc::new(Mutex::new(Progress::default()));
        let seen = Arc::new(Mutex::new(HashSet::new()));
        let completed_keys = Arc::new(Mutex::new(VecDeque::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_config_dir = config_dir.clone();
        let worker_progress = Arc::clone(&progress);
        let worker_seen = Arc::clone(&seen);
        let worker_completed_keys = Arc::clone(&completed_keys);
        let worker_queue = Arc::clone(&queue);
        let worker_cancelled = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name("float-sound-library".to_owned())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    loop {
                        if worker_cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        let job = worker_queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pop_front();
                        let Some(job) = job else { break };
                        {
                            let mut status =
                                worker_progress.lock().unwrap_or_else(|e| e.into_inner());
                            status.pending = status.pending.saturating_sub(1);
                            status.active = true;
                        }
                        let result = capture(&config_dir, &job, &worker_cancelled);
                        if capture_result_is_complete(&result) {
                            if job.key.contains(":named:") {
                                worker_seen
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&job.key);
                            } else {
                                remember_completed_key(
                                    &worker_seen,
                                    &worker_completed_keys,
                                    &job.key,
                                );
                            }
                        } else {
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
                    if worker_cancelled.load(Ordering::Acquire) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            wake,
            queue,
            seen,
            completed_keys,
            progress,
            cancelled,
            catalog,
            save_lock,
            config_dir: worker_config_dir,
            #[cfg(test)]
            catalog_signals_handled: std::sync::atomic::AtomicU64::new(0),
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
                self.enqueue_effect_state(
                    project_dir.clone(),
                    effect.plugin_id(),
                    state_ref,
                    None,
                    &catalog.plugins,
                );
            }
        }
    }

    /// Enqueues a committed preset state together with its known preset name.
    pub(crate) fn enqueue_committed_plugin_state_named(
        &self,
        project_dir: PathBuf,
        plugin_id: float_core::PluginId,
        state_ref: StateBlobRef,
        sound_name: Option<String>,
    ) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let catalog = self.catalog.snapshot();
        self.enqueue_effect_state(
            project_dir,
            &plugin_id,
            state_ref,
            sound_name,
            &catalog.plugins,
        );
    }

    fn enqueue_effect_state(
        &self,
        project_dir: PathBuf,
        plugin_id: &float_core::PluginId,
        state_ref: StateBlobRef,
        sound_name: Option<String>,
        catalog: &[crate::plugin_catalog::PluginCatalogEntry],
    ) {
        if !matches!(
            plugin_id.backend,
            PluginBackendKind::Vst3 | PluginBackendKind::Au
        ) {
            return;
        }
        let qualified = crate::agent_music_operations::qualified_id(plugin_id);
        if qualified.starts_with("au:augn:") {
            return;
        }
        let Some(entry) = canonical_catalog_entry(&qualified, plugin_id.backend, catalog) else {
            return;
        };
        let content_key = plugin_sound_library::capture_id(
            &entry.id,
            &state_ref.hash,
            float_engine::PLUGIN_SOUND_PROBE_VERSION,
        );
        let key = space_scoped_key(&self.config_dir, &content_key);
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        evict_stale_space_keys(&mut seen, &self.completed_keys, &content_key, &key);
        let Some(dedupe_key) = capture_dedupe_key(&mut seen, &key, sound_name.as_deref()) else {
            return;
        };
        let job = Job {
            source: Source::Saved {
                project_dir,
                state_ref,
            },
            plugin: plugin_id_from_entry(plugin_id.backend, entry),
            name: entry.name.clone(),
            sound_name,
            bundle_path: entry.bundle_path.clone(),
            key: dedupe_key.clone(),
            resolve_alias: None,
        };
        if !submit_job(
            &self.queue,
            &self.wake,
            &self.progress,
            &self.cancelled,
            job,
        ) {
            seen.remove(&dedupe_key);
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
        let queue = CaptureQueue {
            wake: &self.wake,
            queue: &self.queue,
            progress: &self.progress,
            seen: &self.seen,
            completed_keys: &self.completed_keys,
            config_dir: &self.config_dir,
            cancelled: &self.cancelled,
        };
        let Some(entry) = canonical_catalog_entry(&qualified, plugin.backend, &catalog.plugins)
        else {
            queue.store_native_snapshot(plugin, "Pending instrument".to_owned(), None, state, true);
            return;
        };
        queue.publish_native_snapshot(
            plugin_id_from_entry(plugin.backend, entry),
            entry.name.clone(),
            entry.bundle_path.clone(),
            state,
        );
    }

    /// Retries retained native snapshots after a catalog scan discovers their instrument.
    pub(crate) fn retry_pending_native(&self) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let catalog = self.catalog.snapshot();
        let mut pending = plugin_sound_library::list_captured_sounds(&self.config_dir)
            .into_iter()
            .filter(|(manifest, _)| manifest.probe.conditions["capture_pending"] == true)
            .filter_map(|(manifest, _)| {
                let backend = match manifest.format.as_str() {
                    "vst3" => PluginBackendKind::Vst3,
                    "au" => PluginBackendKind::Au,
                    _ => return None,
                };
                let entry =
                    canonical_catalog_entry(&manifest.plugin_id, backend, &catalog.plugins)?;
                let canonical_sound_id = plugin_sound_library::capture_id(
                    &entry.id,
                    &manifest.state_hash,
                    float_engine::PLUGIN_SOUND_PROBE_VERSION,
                );
                Some((manifest, backend, entry.clone(), canonical_sound_id))
            })
            .collect::<Vec<_>>();
        pending.sort_by_key(|(manifest, _, _, canonical_id)| manifest.sound_id == *canonical_id);
        for (manifest, backend, entry, canonical_sound_id) in pending {
            let state_hash = manifest.state_hash.clone();
            let canonical_ready =
                plugin_sound_library::is_ready(&self.config_dir, &canonical_sound_id);
            let has_active_embedding = canonical_ready
                && crate::sound_embedding::active_audio_space_for(&self.config_dir).is_ok_and(
                    |space| {
                        plugin_sound_library::has_embedding_for_space(
                            &self.config_dir,
                            &canonical_sound_id,
                            &space,
                        )
                    },
                );
            let Some((sound_id, content_key, resolve_alias)) = pending_native_target(
                &manifest.sound_id,
                &canonical_sound_id,
                canonical_ready,
                has_active_embedding,
            ) else {
                let _ = plugin_sound_library::mark_capture_embedding_present(
                    &self.config_dir,
                    &canonical_sound_id,
                );
                if manifest.sound_id != canonical_sound_id {
                    let _ = plugin_sound_library::mark_capture_resolved(
                        &self.config_dir,
                        &manifest.sound_id,
                        &canonical_sound_id,
                    );
                }
                continue;
            };
            let key = space_scoped_key(&self.config_dir, &content_key);
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            evict_stale_space_keys(&mut seen, &self.completed_keys, &content_key, &key);
            if !seen.insert(key.clone()) {
                continue;
            }
            let job = Job {
                source: Source::Captured {
                    sound_id,
                    state_hash,
                },
                plugin: plugin_id_from_entry(backend, &entry),
                name: entry.name.clone(),
                sound_name: None,
                bundle_path: entry.bundle_path.clone(),
                key: key.clone(),
                resolve_alias,
            };
            if !submit_job(
                &self.queue,
                &self.wake,
                &self.progress,
                &self.cancelled,
                job,
            ) {
                seen.remove(&key);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_active_for_test(&self, active: bool) {
        self.progress.lock().unwrap().active = active;
    }

    pub(crate) fn status(&self) -> Value {
        let status = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        json!({"enabled":true,"pending":status.pending,"active":status.active,
            "completed":status.completed,"failed":status.failed,
            "embedding_unavailable":status.embedding_unavailable,
            "cancelled":self.cancelled.load(Ordering::Acquire)})
    }

    pub(crate) fn cancel(&self) {
        cancel_queued_jobs(
            &self.queue,
            &self.seen,
            &self.completed_keys,
            &self.progress,
            &self.wake,
            &self.cancelled,
        );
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

    /// Records that the catalog watcher finished reacting to one notification.
    #[cfg(test)]
    pub(crate) fn note_catalog_signal_handled(&self) {
        self.catalog_signals_handled.fetch_add(1, Ordering::Release);
    }

    /// Number of catalog notifications the watcher has fully handled.
    #[cfg(test)]
    pub(crate) fn catalog_signals_handled(&self) -> u64 {
        self.catalog_signals_handled.load(Ordering::Acquire)
    }
}

impl Drop for SoundCaptureWorker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn capture(config_dir: &std::path::Path, job: &Job, cancelled: &AtomicBool) -> Result<bool, ()> {
    let (state, captured_manifest) = match &job.source {
        Source::Saved {
            project_dir,
            state_ref,
        } => (load_plugin_state_bounded(project_dir, state_ref)?, None),
        Source::Captured {
            sound_id,
            state_hash,
        } => {
            let directory = config_dir
                .join(plugin_sound_library::CAPTURED_DIR)
                .join(sound_id);
            (
                plugin_sound_library::load_captured_state(config_dir, sound_id, state_hash)
                    .map_err(|_| ())?,
                Some(plugin_sound_library::read_manifest(&directory).map_err(|_| ())?),
            )
        }
    };
    let (calculated_sound_id, mut input) =
        capture_input(&job.plugin, &job.name, job.bundle_path.as_deref(), state);
    input.sound_name = job.sound_name.clone();
    let pending_source_id = captured_manifest
        .as_ref()
        .map(|manifest| manifest.sound_id.clone());
    let capture_pending = captured_manifest
        .as_ref()
        .is_some_and(|manifest| manifest.probe.conditions["capture_pending"] == true);
    if let Some(manifest) = captured_manifest.as_ref() {
        if manifest.plugin_id == input.plugin_id {
            input.plugin_name = manifest.plugin_name.clone();
            input.vendor = manifest.vendor.clone();
        }
        if let Some(conditions) = input.probe.conditions.as_object_mut() {
            conditions.remove("needs_catalog");
            if capture_pending {
                conditions.insert("capture_pending".to_owned(), json!(true));
            }
        }
    }
    let sound_id = calculated_sound_id;
    if let Some(name) = job.sound_name.as_deref() {
        match plugin_sound_library::set_captured_sound_name(config_dir, &sound_id, name) {
            Ok(()) => {}
            Err(plugin_sound_library::CaptureError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(()),
        }
    }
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
                // Record the mode the child actually used; an AU may refuse OfflineRender.
                input.probe.conditions["processing_mode"] = json!(
                    float_engine::plugin_sound_probe_processing_mode(probe.offline_rendering)
                );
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
        finalize_pending_capture(
            config_dir,
            &sound_id,
            capture_pending,
            pending_source_id.as_deref(),
            job.resolve_alias.as_deref(),
        )?;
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
            finalize_pending_capture(
                config_dir,
                &sound_id,
                capture_pending || job.resolve_alias.is_some(),
                pending_source_id.as_deref(),
                job.resolve_alias.as_deref(),
            )?;
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

fn finalize_pending_capture(
    config_dir: &Path,
    sound_id: &str,
    pending: bool,
    source_alias: Option<&str>,
    queued_alias: Option<&str>,
) -> Result<(), ()> {
    if !pending && source_alias.is_none() && queued_alias.is_none() {
        return Ok(());
    }
    plugin_sound_library::mark_capture_embedding_present(config_dir, sound_id).map_err(|_| ())?;
    for alias in [source_alias, queued_alias].into_iter().flatten() {
        if alias != sound_id {
            plugin_sound_library::mark_capture_resolved(config_dir, alias, sound_id)
                .map_err(|_| ())?;
        }
    }
    Ok(())
}

fn load_plugin_state_bounded(project_dir: &Path, state_ref: &StateBlobRef) -> Result<Vec<u8>, ()> {
    const MAX_PLUGIN_STATE_BYTES: u64 = 64 * 1024 * 1024;
    if state_ref.hash.len() != 64
        || !state_ref
            .hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(());
    }
    let path = project_dir
        .join(float_persist::PLUGIN_STATE_DIR)
        .join(&state_ref.hash);
    let file = std::fs::File::open(path).map_err(|_| ())?;
    if file.metadata().map_err(|_| ())?.len() > MAX_PLUGIN_STATE_BYTES {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PLUGIN_STATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.is_empty()
        || bytes.len() as u64 > MAX_PLUGIN_STATE_BYTES
        || blake3::hash(&bytes).to_hex().as_str() != state_ref.hash
    {
        return Err(());
    }
    Ok(bytes)
}

fn capture_result_is_complete(result: &Result<bool, ()>) -> bool {
    matches!(result, Ok(true))
}

const MAX_COMPLETED_DEDUPE_KEYS: usize = 4096;

fn remember_completed_key(
    seen: &Mutex<HashSet<String>>,
    completed: &Mutex<VecDeque<String>>,
    key: &str,
) {
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    let mut completed = completed.lock().unwrap_or_else(|e| e.into_inner());
    completed.retain(|previous| previous != key);
    completed.push_back(key.to_owned());
    while completed.len() > MAX_COMPLETED_DEDUPE_KEYS {
        if let Some(expired) = completed.pop_front() {
            seen.remove(&expired);
        }
    }
}

fn capture_dedupe_key(
    seen: &mut HashSet<String>,
    key: &str,
    sound_name: Option<&str>,
) -> Option<String> {
    if seen.insert(key.to_owned()) {
        return Some(key.to_owned());
    }
    let name = sound_name.filter(|name| !name.trim().is_empty())?;
    let named_key = format!("{key}:named:{}", blake3::hash(name.as_bytes()).to_hex());
    seen.insert(named_key.clone()).then_some(named_key)
}

fn space_scoped_key(config_dir: &Path, content_key: &str) -> String {
    let identity = match crate::sound_embedding::active_audio_space_for(config_dir) {
        Ok(space) => format!(
            "{}\0{}\0{}\0{}\0{}",
            space.model_id, space.revision, space.profile, space.dimensions, space.normalization
        ),
        Err(error) => format!("unavailable\0{}", error.code),
    };
    format!(
        "{content_key}:space:{}",
        blake3::hash(identity.as_bytes()).to_hex()
    )
}

fn evict_stale_space_keys(
    seen: &mut HashSet<String>,
    completed: &Mutex<VecDeque<String>>,
    content_key: &str,
    active_key: &str,
) {
    let prefix = format!("{content_key}:space:");
    seen.retain(|key| !key.starts_with(&prefix) || key.starts_with(active_key));
    completed
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|key| !key.starts_with(&prefix) || key.starts_with(active_key));
}

fn pending_native_target(
    source_id: &str,
    canonical_id: &str,
    canonical_ready: bool,
    has_active_embedding: bool,
) -> Option<(String, String, Option<String>)> {
    if has_active_embedding {
        return None;
    }
    if canonical_ready {
        Some((
            canonical_id.to_owned(),
            canonical_id.to_owned(),
            (source_id != canonical_id).then(|| source_id.to_owned()),
        ))
    } else {
        Some((source_id.to_owned(), source_id.to_owned(), None))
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
                "processing_mode":float_engine::plugin_sound_probe_processing_mode(Some(true)),"signal":"dry-main-output",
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
    wake: &'a mpsc::SyncSender<()>,
    queue: &'a Mutex<VecDeque<Job>>,
    progress: &'a Mutex<Progress>,
    seen: &'a Mutex<HashSet<String>>,
    completed_keys: &'a Mutex<VecDeque<String>>,
    config_dir: &'a std::path::Path,
    cancelled: &'a AtomicBool,
}

impl CaptureQueue<'_> {
    fn store_native_snapshot(
        &self,
        plugin: float_core::PluginId,
        name: String,
        bundle_path: Option<PathBuf>,
        state: Vec<u8>,
        needs_catalog: bool,
    ) -> Option<(String, String)> {
        let (sound_id, mut input) = capture_input(&plugin, &name, bundle_path.as_deref(), state);
        input.probe.conditions["capture_pending"] = json!(true);
        input.probe.conditions["needs_catalog"] = json!(needs_catalog);
        let state_hash = blake3::hash(&input.state).to_hex().to_string();
        if plugin_sound_library::load_captured_state(self.config_dir, &sound_id, &state_hash)
            .is_err()
            && plugin_sound_library::store_captured_sound(self.config_dir, input).is_err()
        {
            return None;
        }
        Some((sound_id, state_hash))
    }

    fn publish_native_snapshot(
        &self,
        plugin: float_core::PluginId,
        name: String,
        bundle_path: Option<PathBuf>,
        state: Vec<u8>,
    ) -> bool {
        // Publish state before checking the content-keyed probe deduplication set.
        let Some((sound_id, state_hash)) = self.store_native_snapshot(
            plugin.clone(),
            name.clone(),
            bundle_path.clone(),
            state,
            false,
        ) else {
            return false;
        };
        let key = space_scoped_key(self.config_dir, &sound_id);
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        evict_stale_space_keys(&mut seen, self.completed_keys, &sound_id, &key);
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
            sound_name: None,
            bundle_path,
            key: key.clone(),
            resolve_alias: None,
        };
        if !submit_job(self.queue, self.wake, self.progress, self.cancelled, job) {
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

fn submit_job(
    queue: &Mutex<VecDeque<Job>>,
    wake: &mpsc::SyncSender<()>,
    progress: &Mutex<Progress>,
    cancelled: &AtomicBool,
    job: Job,
) -> bool {
    let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled.load(Ordering::Acquire) {
        return false;
    }
    let mut status = progress.lock().unwrap_or_else(|e| e.into_inner());
    queue.push_back(job);
    status.pending = status.pending.saturating_add(1);
    match wake.try_send(()) {
        Ok(()) | Err(mpsc::TrySendError::Full(())) => true,
        Err(mpsc::TrySendError::Disconnected(())) => {
            queue.pop_back();
            status.pending = status.pending.saturating_sub(1);
            false
        }
    }
}

fn cancel_queued_jobs(
    queue: &Mutex<VecDeque<Job>>,
    seen: &Mutex<HashSet<String>>,
    completed_keys: &Mutex<VecDeque<String>>,
    progress: &Mutex<Progress>,
    wake: &mpsc::SyncSender<()>,
    cancelled: &AtomicBool,
) {
    cancelled.store(true, Ordering::Release);
    queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
    progress.lock().unwrap_or_else(|e| e.into_inner()).pending = 0;
    seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
    completed_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    let _ = wake.try_send(());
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
    fn native_state_backlog_survives_a_full_wake_channel() {
        let config_dir = tempfile::tempdir().unwrap();
        let (wake, _receiver) = mpsc::sync_channel(1);
        wake.try_send(()).unwrap();
        let progress = Mutex::new(Progress::default());
        let seen = Mutex::new(HashSet::new());
        let completed_keys = Mutex::new(VecDeque::new());
        let queue = Mutex::new(VecDeque::new());
        let cancelled = AtomicBool::new(false);
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:test:vend".into(),
        };
        let mut live_state = vec![1, 2, 3, 4];
        let captured_state = live_state.clone();

        let queued = CaptureQueue {
            wake: &wake,
            queue: &queue,
            progress: &progress,
            seen: &seen,
            completed_keys: &completed_keys,
            config_dir: config_dir.path(),
            cancelled: &cancelled,
        }
        .publish_native_snapshot(
            plugin,
            "Test AU".to_owned(),
            None,
            captured_state.clone(),
        );
        live_state[0] = 99;

        assert!(queued);
        assert_eq!(progress.lock().unwrap().pending, 1);
        assert_eq!(queue.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap().len(), 1);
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
    fn cancellation_wakeup_race_cannot_leave_pending_jobs() {
        let (wake, receiver) = mpsc::sync_channel(1);
        let queue = Mutex::new(VecDeque::new());
        let seen = Mutex::new(HashSet::new());
        let completed_keys = Mutex::new(VecDeque::new());
        let progress = Mutex::new(Progress::default());
        let cancelled = AtomicBool::new(false);
        let (queued, queued_rx) = mpsc::sync_channel(1);
        let producer_queue = &queue;
        let producer_wake = &wake;
        let producer_progress = &progress;
        let producer_cancelled = &cancelled;
        std::thread::scope(|scope| {
            let producer = scope.spawn(|| {
                for index in 0..128 {
                    let key = format!("state-{index}");
                    let job = Job {
                        source: Source::Saved {
                            project_dir: PathBuf::new(),
                            state_ref: StateBlobRef {
                                hash: String::new(),
                            },
                        },
                        plugin: float_core::PluginId {
                            backend: PluginBackendKind::Vst3,
                            id: "fixture".to_owned(),
                        },
                        name: "fixture".to_owned(),
                        sound_name: None,
                        bundle_path: None,
                        key,
                        resolve_alias: None,
                    };
                    let _ = submit_job(
                        producer_queue,
                        producer_wake,
                        producer_progress,
                        producer_cancelled,
                        job,
                    );
                    if index == 0 {
                        queued.send(()).unwrap();
                    }
                }
            });
            queued_rx.recv().unwrap();
            cancel_queued_jobs(&queue, &seen, &completed_keys, &progress, &wake, &cancelled);
            producer.join().unwrap();
        });
        assert!(queue.lock().unwrap().is_empty());
        assert_eq!(progress.lock().unwrap().pending, 0);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn metadata_backlog_accepts_more_jobs_than_wake_capacity() {
        let (wake, receiver) = mpsc::sync_channel(1);
        let queue = Mutex::new(VecDeque::new());
        let progress = Mutex::new(Progress::default());
        let cancelled = AtomicBool::new(false);
        for index in 0..40 {
            let job = Job {
                source: Source::Saved {
                    project_dir: PathBuf::new(),
                    state_ref: StateBlobRef {
                        hash: index.to_string(),
                    },
                },
                plugin: float_core::PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "fixture".to_owned(),
                },
                name: "fixture".to_owned(),
                sound_name: None,
                bundle_path: None,
                key: format!("key-{index}"),
                resolve_alias: None,
            };
            assert!(submit_job(&queue, &wake, &progress, &cancelled, job));
        }
        assert_eq!(receiver.try_iter().count(), 1);
        assert_eq!(queue.lock().unwrap().len(), 40);
        assert_eq!(progress.lock().unwrap().pending, 40);
        queue.lock().unwrap().clear();
        progress.lock().unwrap().pending = 0;
    }

    #[test]
    fn completed_dedupe_keys_are_bounded_and_space_switch_drops_stale_fifo_entries() {
        let seen = Mutex::new(HashSet::new());
        let completed = Mutex::new(VecDeque::new());
        for index in 0..=MAX_COMPLETED_DEDUPE_KEYS {
            let key = format!("content-{index}:space:a");
            seen.lock().unwrap().insert(key.clone());
            remember_completed_key(&seen, &completed, &key);
        }
        assert_eq!(completed.lock().unwrap().len(), MAX_COMPLETED_DEDUPE_KEYS);
        assert!(!seen.lock().unwrap().contains("content-0:space:a"));

        let content = "content-last";
        let active_key = format!("{content}:space:b");
        {
            let mut seen = seen.lock().unwrap();
            seen.insert(format!("{content}:space:a"));
            seen.insert(active_key.clone());
            evict_stale_space_keys(&mut seen, &completed, content, &active_key);
        }
        assert!(!seen.lock().unwrap().contains(&format!("{content}:space:a")));
        assert!(seen.lock().unwrap().contains(&active_key));
        assert!(
            !completed
                .lock()
                .unwrap()
                .iter()
                .any(|key| key.starts_with(&format!("{content}:space:a")))
        );
    }

    #[test]
    fn native_snapshot_is_persisted_for_catalog_retry_without_a_probe_job() {
        let config_dir = tempfile::tempdir().unwrap();
        let (wake, _receiver) = mpsc::sync_channel(1);
        let progress = Mutex::new(Progress::default());
        let seen = Mutex::new(HashSet::new());
        let queue_backlog = Mutex::new(VecDeque::new());
        let completed_keys = Mutex::new(VecDeque::new());
        let cancelled = AtomicBool::new(false);
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Vst3,
            id: "/Library/Audio/Plug-Ins/VST3/Pending.vst3".into(),
        };
        let bytes = vec![8, 5, 3, 1];
        let state_hash = blake3::hash(&bytes).to_hex().to_string();
        let queue = CaptureQueue {
            wake: &wake,
            queue: &queue_backlog,
            progress: &progress,
            seen: &seen,
            completed_keys: &completed_keys,
            config_dir: config_dir.path(),
            cancelled: &cancelled,
        };

        let (sound_id, stored_hash) = queue
            .store_native_snapshot(
                plugin,
                "Pending instrument".into(),
                None,
                bytes.clone(),
                true,
            )
            .unwrap();
        let manifest = plugin_sound_library::read_manifest(
            &config_dir
                .path()
                .join(plugin_sound_library::CAPTURED_DIR)
                .join(&sound_id),
        )
        .unwrap();
        assert_eq!(stored_hash, state_hash);
        assert_eq!(manifest.probe.conditions["capture_pending"], true);
        assert_eq!(manifest.probe.conditions["needs_catalog"], true);
        assert_eq!(
            plugin_sound_library::load_captured_state(config_dir.path(), &sound_id, &state_hash)
                .unwrap(),
            bytes
        );
        assert!(queue_backlog.lock().unwrap().is_empty());
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn saved_state_reads_are_bounded_and_hash_verified() {
        let project_dir = tempfile::tempdir().unwrap();
        let blob_dir = project_dir.path().join(float_persist::PLUGIN_STATE_DIR);
        std::fs::create_dir_all(&blob_dir).unwrap();
        let bytes = b"saved plugin state";
        let hash = blake3::hash(bytes).to_hex().to_string();
        std::fs::write(blob_dir.join(&hash), bytes).unwrap();
        assert_eq!(
            load_plugin_state_bounded(project_dir.path(), &StateBlobRef { hash: hash.clone() })
                .unwrap(),
            bytes
        );
        assert!(
            load_plugin_state_bounded(
                project_dir.path(),
                &StateBlobRef {
                    hash: "f".repeat(64)
                }
            )
            .is_err()
        );

        let oversize_hash = "a".repeat(64);
        let oversized = std::fs::File::create(blob_dir.join(&oversize_hash)).unwrap();
        oversized.set_len(64 * 1024 * 1024 + 1).unwrap();
        assert!(
            load_plugin_state_bounded(
                project_dir.path(),
                &StateBlobRef {
                    hash: oversize_hash
                }
            )
            .is_err()
        );
    }

    #[test]
    fn embedding_degraded_results_do_not_permanently_dedupe_capture() {
        assert!(capture_result_is_complete(&Ok(true)));
        assert!(!capture_result_is_complete(&Ok(false)));
        assert!(!capture_result_is_complete(&Err(())));
    }

    #[test]
    fn explicit_name_requeues_state_once_after_generic_capture() {
        let mut seen = HashSet::new();
        assert_eq!(
            capture_dedupe_key(&mut seen, "state", None),
            Some("state".into())
        );
        let named = capture_dedupe_key(&mut seen, "state", Some("Warm Pad")).unwrap();
        assert_ne!(named, "state");
        assert_eq!(
            capture_dedupe_key(&mut seen, "state", Some("Warm Pad")),
            None
        );
        assert!(capture_dedupe_key(&mut seen, "state", Some("Bright Keys")).is_some());
    }

    #[test]
    fn ready_preview_without_embedding_retries_canonical_state_and_keeps_alias() {
        let selected = pending_native_target("alias-id", "canonical-id", true, false).unwrap();
        assert_eq!(selected.0, "canonical-id");
        assert_eq!(selected.1, "canonical-id");
        assert_eq!(selected.2.as_deref(), Some("alias-id"));
        assert!(pending_native_target("same", "same", true, true).is_none());
        assert_eq!(
            pending_native_target("alias-id", "canonical-id", false, false)
                .unwrap()
                .0,
            "alias-id"
        );
    }

    #[test]
    fn worker_retries_cached_ready_sound_after_embedding_is_unavailable() {
        let config_dir = tempfile::tempdir().unwrap();
        let runtime_dir = config_dir.path().join("sound-library");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::write(
            runtime_dir.join("embedding-runtime.json"),
            serde_json::json!({
                "model_dir": config_dir.path().join("missing-float-embedding-model"),
            })
            .to_string(),
        )
        .unwrap();
        let catalog = PluginCatalogManager::default();
        let entry = fixture();
        catalog.publish_test_catalog(vec![entry.clone()]);
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Vst3,
            id: entry.id.trim_start_matches("vst3:").to_owned(),
        };
        let state = vec![9, 8, 7, 6];
        let (sound_id, mut input) = capture_input(&plugin, &entry.name, None, state.clone());
        input.probe.status = "ready".to_owned();
        input.probe.conditions["capture_pending"] = json!(true);
        input.audio = vec![0.1, -0.1, 0.2, -0.2];
        input.analysis = json!({"peak":0.2,"rms":0.158});
        let stored = plugin_sound_library::store_captured_sound(config_dir.path(), input).unwrap();
        assert_eq!(stored.sound_id, sound_id);
        assert!(stored.ready);

        let worker = SoundCaptureWorker::new(
            config_dir.path().to_path_buf(),
            catalog,
            Arc::new(Mutex::new(())),
        )
        .unwrap();
        for expected_completed in 1..=2 {
            worker.retry_pending_native();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let status = worker.status();
                if status["completed"].as_u64() == Some(expected_completed)
                    && status["pending"].as_u64() == Some(0)
                    && status["active"] == false
                {
                    assert_eq!(status["embedding_unavailable"], expected_completed);
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "capture did not settle: {status}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let manifest = plugin_sound_library::read_manifest(
            &config_dir
                .path()
                .join(plugin_sound_library::CAPTURED_DIR)
                .join(&sound_id),
        )
        .unwrap();
        assert_eq!(
            manifest.state_hash,
            blake3::hash(&state).to_hex().to_string()
        );
        assert_eq!(manifest.probe.conditions["capture_pending"], true);
        assert_eq!(manifest.status, "ready");
        assert!(manifest.embedding.is_none());
        assert_eq!(manifest.preview_hash, stored.preview_hash);
        assert_eq!(
            plugin_sound_library::load_captured_state(
                config_dir.path(),
                &sound_id,
                &manifest.state_hash,
            )
            .unwrap(),
            state
        );
        worker.cancel();
        assert!(worker.is_cancelled());
    }

    #[test]
    fn worker_reindexes_cached_preview_when_runtime_space_changes_and_changes_back() {
        let config_dir = tempfile::tempdir().unwrap();
        let project_dir = tempfile::tempdir().unwrap();
        let entry = fixture();
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Vst3,
            id: entry.id.trim_start_matches("vst3:").to_owned(),
        };
        let state = vec![3, 1, 4, 1, 5];
        let state_hash = blake3::hash(&state).to_hex().to_string();
        let sound_id = plugin_sound_library::capture_id(
            &entry.id,
            &state_hash,
            float_engine::PLUGIN_SOUND_PROBE_VERSION,
        );
        let mut input = capture_input(&plugin, &entry.name, None, state.clone()).1;
        input.probe.status = "ready".to_owned();
        input.audio = vec![0.1, -0.1, 0.2, -0.2];
        input.analysis = json!({"peak":0.2,"rms":0.158});
        input.embedding = Some(crate::sound_embedding::SoundEmbedding {
            space_profile: "float-sound-search-v1".to_owned(),
            vector: vec![1.0 / 768.0_f32.sqrt(); 768],
            model_id: "test-model".to_owned(),
            revision: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            dimensions: 768,
            normalization: "l2".to_owned(),
            prompt: None,
            preprocessing: Some("audio16kmono".to_owned()),
        });
        let stored = plugin_sound_library::store_captured_sound(config_dir.path(), input).unwrap();
        assert!(stored.ready);

        let state_dir = project_dir.path().join(float_persist::PLUGIN_STATE_DIR);
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join(&state_hash), &state).unwrap();
        let state_ref = StateBlobRef {
            hash: state_hash.clone(),
        };
        let catalog = PluginCatalogManager::default();
        catalog.publish_test_catalog(vec![entry]);
        write_invalid_runtime(
            config_dir.path(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        let worker = SoundCaptureWorker::new(
            config_dir.path().to_path_buf(),
            catalog,
            Arc::new(Mutex::new(())),
        )
        .unwrap();

        worker.enqueue_committed_plugin_state_named(
            project_dir.path().to_path_buf(),
            plugin.clone(),
            state_ref.clone(),
            None,
        );
        wait_for_completed(&worker, 1);
        assert_eq!(worker.status()["embedding_unavailable"], 0);

        write_invalid_runtime(
            config_dir.path(),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        );
        worker.enqueue_committed_plugin_state_named(
            project_dir.path().to_path_buf(),
            plugin.clone(),
            state_ref.clone(),
            None,
        );
        wait_for_completed(&worker, 2);
        assert_eq!(worker.status()["embedding_unavailable"], 1);
        let (_, preview_hash) =
            plugin_sound_library::preview_snapshot(config_dir.path(), &sound_id).unwrap();
        plugin_sound_library::update_embedding(
            config_dir.path(),
            &sound_id,
            &preview_hash,
            crate::sound_embedding::SoundEmbedding {
                space_profile: "float-sound-search-v1".to_owned(),
                vector: vec![1.0 / 768.0_f32.sqrt(); 768],
                model_id: "test-model".to_owned(),
                revision: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                dimensions: 768,
                normalization: "l2".to_owned(),
                prompt: None,
                preprocessing: Some("audio16kmono".to_owned()),
            },
        )
        .unwrap();

        write_invalid_runtime(
            config_dir.path(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        worker.enqueue_committed_plugin_state_named(
            project_dir.path().to_path_buf(),
            plugin,
            state_ref,
            None,
        );
        wait_for_completed(&worker, 3);
        assert_eq!(worker.status()["embedding_unavailable"], 2);
        let manifest = plugin_sound_library::read_manifest(
            &config_dir
                .path()
                .join(plugin_sound_library::CAPTURED_DIR)
                .join(sound_id),
        )
        .unwrap();
        assert_eq!(
            manifest.embedding.unwrap().revision,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        worker.cancel();
    }

    #[test]
    fn worker_drains_more_than_channel_capacity_of_cached_state_refs() {
        let config_dir = tempfile::tempdir().unwrap();
        let project_dir = tempfile::tempdir().unwrap();
        let entry = fixture();
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Vst3,
            id: entry.id.trim_start_matches("vst3:").to_owned(),
        };
        let revision = "cccccccccccccccccccccccccccccccccccccccc";
        write_invalid_runtime(config_dir.path(), revision);
        let state_dir = project_dir.path().join(float_persist::PLUGIN_STATE_DIR);
        std::fs::create_dir_all(&state_dir).unwrap();
        let catalog = PluginCatalogManager::default();
        catalog.publish_test_catalog(vec![entry]);
        let worker = SoundCaptureWorker::new(
            config_dir.path().to_path_buf(),
            catalog,
            Arc::new(Mutex::new(())),
        )
        .unwrap();

        for index in 0..40_u8 {
            let state = vec![index, index.wrapping_add(1), 7, 9];
            let state_hash = blake3::hash(&state).to_hex().to_string();
            std::fs::write(state_dir.join(&state_hash), &state).unwrap();
            let mut input = capture_input(&plugin, "Kontakt 8", None, state).1;
            input.probe.status = "ready".to_owned();
            input.audio = vec![0.1, -0.1, 0.2, -0.2];
            input.analysis = json!({"peak":0.2,"rms":0.158});
            input.embedding = Some(crate::sound_embedding::SoundEmbedding {
                space_profile: "float-sound-search-v1".to_owned(),
                vector: vec![1.0 / 768.0_f32.sqrt(); 768],
                model_id: "test-model".to_owned(),
                revision: revision.to_owned(),
                dimensions: 768,
                normalization: "l2".to_owned(),
                prompt: None,
                preprocessing: Some("audio16kmono".to_owned()),
            });
            plugin_sound_library::store_captured_sound(config_dir.path(), input).unwrap();
            worker.enqueue_committed_plugin_state_named(
                project_dir.path().to_path_buf(),
                plugin.clone(),
                StateBlobRef { hash: state_hash },
                None,
            );
        }
        wait_for_completed(&worker, 40);
        assert_eq!(worker.status()["pending"], 0);
        assert_eq!(worker.status()["failed"], 0);
        worker.cancel();
    }

    fn write_invalid_runtime(config_dir: &Path, revision: &str) {
        let runtime_dir = config_dir.join("sound-library");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::write(
            runtime_dir.join("embedding-runtime.json"),
            serde_json::json!({
                "model_dir": config_dir.join("missing-float-embedding-model"),
                "model_id": "test-model",
                "revision": revision,
            })
            .to_string(),
        )
        .unwrap();
    }

    fn wait_for_completed(worker: &SoundCaptureWorker, expected: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = worker.status();
            if status["completed"].as_u64() == Some(expected)
                && status["pending"] == 0
                && status["active"] == false
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "capture did not settle: {status}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn successive_native_states_from_one_instance_are_saved_and_deduped_by_content() {
        let config_dir = tempfile::tempdir().unwrap();
        let (wake, _receiver) = mpsc::sync_channel(1);
        let progress = Mutex::new(Progress::default());
        let seen = Mutex::new(HashSet::new());
        let queue_backlog = Mutex::new(VecDeque::new());
        let completed_keys = Mutex::new(VecDeque::new());
        let cancelled = AtomicBool::new(false);
        let plugin = float_core::PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:test:vend".into(),
        };
        let queue = CaptureQueue {
            wake: &wake,
            queue: &queue_backlog,
            progress: &progress,
            seen: &seen,
            completed_keys: &completed_keys,
            config_dir: config_dir.path(),
            cancelled: &cancelled,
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
        assert_eq!(queue_backlog.lock().unwrap().len(), 2);
        assert_eq!(progress.lock().unwrap().pending, 2);
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    fn fixture() -> crate::plugin_catalog::PluginCatalogEntry {
        crate::plugin_catalog::PluginCatalogEntry {
            id: "vst3:5653544E694B386B6F6E74616B742038".into(),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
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
