//! Offline semantic search over user-approved loop folders.

use crate::settings::{AppSettings, LoopEntry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

const INDEX_FILE: &str = "sound-library/loop-index.json";
const INDEX_VERSION: u32 = 1;
static INDEX_GATE: OnceLock<Mutex<()>> = OnceLock::new();
static INDEXER_STARTED: AtomicBool = AtomicBool::new(false);
static REFRESH_REQUESTED: AtomicBool = AtomicBool::new(true);
static INDEXING: AtomicBool = AtomicBool::new(false);
static LAST_UNAVAILABLE: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_BUSY: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_TIMEOUT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EmbeddingFailureCache {
    code: String,
    space: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexedLoop {
    entry: LoopEntry,
    size: u64,
    modified_ns: u128,
    embedding: Option<crate::sound_embedding::SoundEmbedding>,
    analysis: Value,
    #[serde(default)]
    embedding_failure: Option<EmbeddingFailureCache>,
}

#[derive(Default, Serialize, Deserialize)]
struct LoopIndex {
    version: u32,
    entries: Vec<IndexedLoop>,
    last_error: Option<String>,
}

/// Starts a low-priority worker that incrementally refreshes the persistent index.
pub(crate) fn start_background_indexer(config_dir: PathBuf) {
    if INDEXER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::Builder::new()
        .name("float-loop-indexer".to_owned())
        .spawn(move || {
            loop {
                if REFRESH_REQUESTED.swap(false, Ordering::AcqRel) {
                    INDEXING.store(true, Ordering::Release);
                    let _ = refresh(&config_dir);
                    INDEXING.store(false, Ordering::Release);
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        })
        .ok();
}

/// Queues an index refresh and returns its current progress counters.
pub(crate) fn request_refresh(config_dir: &Path, force: bool) -> Value {
    start_background_indexer(config_dir.to_path_buf());
    let unavailable_recently = LAST_UNAVAILABLE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(300)));
    let busy_recently = LAST_BUSY
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(10)));
    let timeout_recently = LAST_TIMEOUT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(300)));
    if force
        || !INDEXING.load(Ordering::Acquire)
            && !unavailable_recently
            && !busy_recently
            && !timeout_recently
    {
        if force && let Ok(mut last) = LAST_UNAVAILABLE.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        if force && let Ok(mut last) = LAST_BUSY.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        if force && let Ok(mut last) = LAST_TIMEOUT.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        REFRESH_REQUESTED.store(true, Ordering::Release);
    }
    let index = read_index(&config_dir.join(INDEX_FILE));
    json!({"queued": true, "indexing": INDEXING.load(Ordering::Acquire) || REFRESH_REQUESTED.load(Ordering::Acquire), "total": index.entries.len(), "embedded": index.entries.iter().filter(|item| item.embedding.is_some()).count(), "last_error": index.last_error})
}

/// Refreshes changed files and embeds new audio in bounded batches.
pub(crate) fn refresh(config_dir: &Path) -> Result<Value, String> {
    let _gate = INDEX_GATE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "loop index is unavailable".to_owned())?;
    // Multiple GUI/headless processes share one index and model runtime. Serialize
    // the whole refresh so another process can reuse the first one's vectors.
    let root = config_dir.join("sound-library");
    std::fs::create_dir_all(&root)
        .map_err(|_| "loop index directory could not be created".to_owned())?;
    let process_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("loop-index.lock"))
        .map_err(|_| "loop index lock is unavailable".to_owned())?;
    process_lock
        .lock()
        .map_err(|_| "loop index lock could not be acquired".to_owned())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    refresh_with_settings(config_dir, &settings)
}

fn refresh_with_settings(config_dir: &Path, settings: &AppSettings) -> Result<Value, String> {
    refresh_with_settings_using(config_dir, settings, embed_resilient)
}

fn refresh_with_settings_using(
    config_dir: &Path,
    settings: &AppSettings,
    mut embed_batch: impl FnMut(
        &Path,
        &[(LoopEntry, u64, u128)],
    ) -> (
        Vec<Option<crate::sound_embedding::SoundEmbedding>>,
        Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
        Option<crate::sound_embedding::SoundEmbeddingError>,
    ),
) -> Result<Value, String> {
    let path = config_dir.join(INDEX_FILE);
    let mut index = read_index(&path);
    let previous = index
        .entries
        .drain(..)
        .map(|item| (item.entry.path.clone(), item))
        .collect::<std::collections::HashMap<_, _>>();
    let entries = crate::settings::index_loop_library(settings);
    // Enforce the configured-folder boundary before reading audio, not only
    // when returning search results. The directory walker can encounter a
    // symlink that resolves outside an approved root.
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let active_space = crate::sound_embedding::active_audio_space_for(config_dir).ok();
    if active_space.is_some() {
        index.last_error = None;
    }
    let mut kept = Vec::with_capacity(entries.len());
    let mut pending = Vec::new();
    for entry in approved_loop_entries(entries, &approved_roots) {
        let (size, modified_ns) = file_stamp(Path::new(&entry.path));
        if let Some(mut old) = previous.get(&entry.path).cloned()
            && !needs_embedding_refresh(&old, size, modified_ns, active_space.as_ref())
        {
            old.entry = entry;
            kept.push(old);
        } else {
            pending.push((entry, size, modified_ns));
        }
    }
    let mut embedded = 0usize;
    // Four source files cap decoded temporary PCM at 128 MiB even when each
    // WAV reaches the worker's 8-million-sample input limit.
    for chunk in pending.chunks(4) {
        // Publish metadata before inference so a large library becomes searchable incrementally.
        for (entry, size, modified_ns) in chunk {
            kept.push(IndexedLoop {
                entry: entry.clone(),
                size: *size,
                modified_ns: *modified_ns,
                embedding: None,
                analysis: analyze_file(Path::new(&entry.path)),
                embedding_failure: None,
            });
        }
        publish_progress(&path, &mut index, &kept)?;
        let (vectors, item_errors, batch_error) = embed_batch(config_dir, chunk);
        for (((entry, _, _), embedding), item_error) in chunk.iter().zip(vectors).zip(item_errors) {
            embedded += usize::from(embedding.is_some());
            if let Some(stored) = kept
                .iter_mut()
                .find(|stored| stored.entry.path == entry.path)
            {
                stored.embedding = embedding;
                stored.embedding_failure = if stored.embedding.is_some() {
                    None
                } else {
                    item_error
                        .filter(|error| error.code == "invalid_input")
                        .map(|error| EmbeddingFailureCache {
                            code: error.code,
                            space: active_space.as_ref().map_or_else(String::new, space_key),
                        })
                };
            }
        }
        // Do not publish a vector for bytes different from the ones that were
        // embedded. A later refresh retries entries with a missing vector.
        for (entry, size, modified_ns) in chunk {
            let (current_size, current_modified_ns) = file_stamp(Path::new(&entry.path));
            if (current_size != *size || current_modified_ns != *modified_ns)
                && let Some(stored) = kept
                    .iter_mut()
                    .find(|stored| stored.entry.path == entry.path)
            {
                stored.size = current_size;
                stored.modified_ns = current_modified_ns;
                stored.embedding = None;
                stored.embedding_failure = None;
                stored.analysis = analyze_file(Path::new(&entry.path));
            }
        }
        if let Some(error) = batch_error {
            index.last_error = Some(format!("{}: {}", error.code, error.message));
            if is_terminal_worker_error(&error.code) {
                if matches!(
                    error.code.as_str(),
                    "not_available" | "configuration_invalid" | "configuration_unavailable"
                ) && let Ok(mut last) = LAST_UNAVAILABLE.get_or_init(|| Mutex::new(None)).lock()
                {
                    *last = Some(Instant::now());
                }
                if error.code == "busy"
                    && let Ok(mut last) = LAST_BUSY.get_or_init(|| Mutex::new(None)).lock()
                {
                    *last = Some(Instant::now());
                }
                if error.code == "timeout"
                    && let Ok(mut last) = LAST_TIMEOUT.get_or_init(|| Mutex::new(None)).lock()
                {
                    *last = Some(Instant::now());
                }
                // A missing runtime affects every file; one batch failure is enough.
                let current_paths = chunk
                    .iter()
                    .map(|item| item.0.path.clone())
                    .collect::<std::collections::HashSet<_>>();
                let kept_paths = kept
                    .iter()
                    .map(|stored| stored.entry.path.clone())
                    .collect::<std::collections::HashSet<_>>();
                let remaining = pending
                    .iter()
                    .filter(|item| {
                        !current_paths.contains(&item.0.path) && !kept_paths.contains(&item.0.path)
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                for (entry, size, modified_ns) in &remaining {
                    kept.push(IndexedLoop {
                        entry: entry.clone(),
                        size: *size,
                        modified_ns: *modified_ns,
                        embedding: None,
                        analysis: analyze_file(Path::new(&entry.path)),
                        embedding_failure: None,
                    });
                }
                publish_progress(&path, &mut index, &kept)?;
                break;
            }
        }
        publish_progress(&path, &mut index, &kept)?;
    }
    kept.sort_by_key(|item| item.entry.name.to_lowercase());
    index.version = INDEX_VERSION;
    index.entries = kept;
    write_index(&path, &index)?;
    Ok(
        json!({"total": index.entries.len(), "embedded": embedded, "indexed": index.entries.iter().filter(|item| item.embedding.is_some()).count(), "last_error": index.last_error}),
    )
}

fn embed_resilient(
    config_dir: &Path,
    items: &[(LoopEntry, u64, u128)],
) -> (
    Vec<Option<crate::sound_embedding::SoundEmbedding>>,
    Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
    Option<crate::sound_embedding::SoundEmbeddingError>,
) {
    if items.is_empty() {
        return (Vec::new(), Vec::new(), None);
    }
    let paths = items
        .iter()
        .map(|item| PathBuf::from(&item.0.path))
        .collect::<Vec<_>>();
    match crate::sound_embedding::embed_audio_batch_for(config_dir, &paths) {
        Ok(vectors) if vectors.len() == items.len() => (
            vectors.into_iter().map(Some).collect(),
            vec![None; items.len()],
            None,
        ),
        Ok(_) => {
            let error = crate::sound_embedding::SoundEmbeddingError {
                code: "invalid_model_output".to_owned(),
                message: "model returned an unexpected number of embeddings".to_owned(),
            };
            (
                vec![None; items.len()],
                vec![Some(error.clone()); items.len()],
                Some(error),
            )
        }
        Err(error)
            if matches!(
                error.code.as_str(),
                "not_available"
                    | "configuration_invalid"
                    | "configuration_unavailable"
                    | "busy"
                    | "timeout"
            ) =>
        {
            (
                vec![None; items.len()],
                vec![None; items.len()],
                Some(error),
            )
        }
        Err(error) if items.len() > 1 => {
            let middle = items.len() / 2;
            let (mut left, mut left_item_errors, left_error) =
                embed_resilient(config_dir, &items[..middle]);
            let (right, right_item_errors, right_error) =
                embed_resilient(config_dir, &items[middle..]);
            left.extend(right);
            left_item_errors.extend(right_item_errors);
            (
                left,
                left_item_errors,
                left_error.or(right_error).or(Some(error)),
            )
        }
        Err(error) => (vec![None], vec![Some(error.clone())], Some(error)),
    }
}

fn is_terminal_worker_error(code: &str) -> bool {
    matches!(
        code,
        "not_available"
            | "configuration_invalid"
            | "configuration_unavailable"
            | "busy"
            | "timeout"
    )
}

fn retry_cooldown_active(last_failure: Instant, cooldown: std::time::Duration) -> bool {
    last_failure.elapsed() < cooldown
}

fn query_embedding_for_search(
    approved: &[&IndexedLoop],
    active_space: Result<
        crate::sound_embedding::SoundEmbeddingSpace,
        crate::sound_embedding::SoundEmbeddingError,
    >,
    embed_text: impl FnOnce() -> Result<
        crate::sound_embedding::SoundEmbedding,
        crate::sound_embedding::SoundEmbeddingError,
    >,
) -> Result<
    Option<crate::sound_embedding::SoundEmbedding>,
    crate::sound_embedding::SoundEmbeddingError,
> {
    match active_space {
        Ok(space) => {
            let has_compatible_audio = approved.iter().any(|item| {
                item.embedding
                    .as_ref()
                    .is_some_and(|embedding| embedding.matches_space(&space))
            });
            if has_compatible_audio {
                embed_text().map(Some)
            } else {
                Ok(None)
            }
        }
        Err(error) if approved.iter().any(|item| item.embedding.is_some()) => Err(error),
        Err(_) => Ok(None),
    }
}

fn search_degradation(
    semantic_available: bool,
    indexing: bool,
    query_error: Option<&crate::sound_embedding::SoundEmbeddingError>,
    index_error: Option<&str>,
) -> (Option<String>, Option<String>) {
    if semantic_available {
        return (None, None);
    }
    if let Some(error) = query_error {
        return (Some(error.code.clone()), Some(error.message.clone()));
    }
    if let Some(error) = index_error {
        let (code, message) = error.split_once(": ").unwrap_or(("index_error", error));
        return (Some(code.to_owned()), Some(message.to_owned()));
    }
    if indexing {
        return (
            Some("indexing".to_owned()),
            Some("Loop embeddings are still being indexed".to_owned()),
        );
    }
    (
        Some("no_embeddings".to_owned()),
        Some(
            "No compatible audio embeddings are available; showing filename and tag matches"
                .to_owned(),
        ),
    )
}

fn needs_embedding_refresh(
    old: &IndexedLoop,
    size: u64,
    modified_ns: u128,
    active_space: Option<&crate::sound_embedding::SoundEmbeddingSpace>,
) -> bool {
    old.size != size
        || old.modified_ns != modified_ns
        || old.embedding.as_ref().is_some_and(|embedding| {
            active_space.is_some_and(|space| !embedding.matches_space(space))
        })
        || old.embedding.is_none() && {
            !old.embedding_failure.as_ref().is_some_and(|failure| {
                failure.code == "invalid_input"
                    && active_space.is_none_or(|space| failure.space == space_key(space))
            })
        }
}

fn space_key(space: &crate::sound_embedding::SoundEmbeddingSpace) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        space.model_id, space.revision, space.profile, space.dimensions, space.normalization
    )
}

fn publish_progress(
    path: &Path,
    index: &mut LoopIndex,
    entries: &[IndexedLoop],
) -> Result<(), String> {
    index.version = INDEX_VERSION;
    index.entries = entries.to_vec();
    write_index(path, index)
}

fn is_approved_loop_path(path: &Path, canonical_roots: &[PathBuf]) -> bool {
    path.canonicalize().is_ok_and(|candidate| {
        canonical_roots
            .iter()
            .any(|root| candidate.starts_with(root))
    })
}

fn approved_loop_entries(entries: Vec<LoopEntry>, canonical_roots: &[PathBuf]) -> Vec<LoopEntry> {
    entries
        .into_iter()
        .filter_map(|mut entry| {
            let canonical = Path::new(&entry.path).canonicalize().ok()?;
            if !canonical_roots
                .iter()
                .any(|root| canonical.starts_with(root))
            {
                return None;
            }
            // Persist and hand to the decoder the canonical in-root path, so
            // an approved symlink alias cannot later be retargeted elsewhere.
            entry.path = canonical.to_string_lossy().into_owned();
            Some(entry)
        })
        .collect()
}

fn read_index(path: &Path) -> LoopIndex {
    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    let mut bytes = Vec::new();
    let Some(file) = std::fs::File::open(path).ok() else {
        return LoopIndex::default();
    };
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BYTES {
        return LoopIndex::default();
    }
    serde_json::from_slice::<LoopIndex>(&bytes)
        .ok()
        .filter(|index| index.version == INDEX_VERSION)
        .unwrap_or_default()
}

fn write_index(path: &Path, index: &LoopIndex) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "loop index path is invalid".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|_| "loop index could not be created".to_owned())?;
    let temporary = parent.join("loop-index.pending.json");
    std::fs::write(
        &temporary,
        serde_json::to_vec(index).map_err(|_| "loop index could not be encoded".to_owned())?,
    )
    .map_err(|_| "loop index could not be written".to_owned())?;
    std::fs::rename(temporary, path).map_err(|_| "loop index could not be published".to_owned())
}

fn file_stamp(path: &Path) -> (u64, u128) {
    std::fs::metadata(path)
        .map(|metadata| {
            (
                metadata.len(),
                metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |duration| duration.as_nanos()),
            )
        })
        .unwrap_or_default()
}

fn stamp_matches(item: &IndexedLoop) -> bool {
    file_stamp(Path::new(&item.entry.path)) == (item.size, item.modified_ns)
}

fn is_approved_and_current(item: &IndexedLoop, canonical_roots: &[PathBuf]) -> bool {
    is_approved_loop_path(Path::new(&item.entry.path), canonical_roots) && stamp_matches(item)
}

fn analyze_file(path: &Path) -> Value {
    let Ok(reader) = hound::WavReader::open(path) else {
        return Value::Null;
    };
    let spec = reader.spec();
    const MAX_SECONDS: u64 = 60;
    const MAX_SAMPLES: u64 = 16 * 1024 * 1024;
    let frames = u64::from(reader.duration());
    let duration = frames as f64 / f64::from(spec.sample_rate.max(1));
    let channels = u64::from(spec.channels);
    if spec.channels == 0
        || spec.channels > 64
        || !(8_000..=384_000).contains(&spec.sample_rate)
        || !matches!(
            (spec.sample_format, spec.bits_per_sample),
            (hound::SampleFormat::Float, 32) | (hound::SampleFormat::Int, 8 | 16 | 24 | 32)
        )
    {
        return Value::Null;
    }
    let analyzed_frames = frames
        .min(u64::from(spec.sample_rate) * MAX_SECONDS)
        .min(MAX_SAMPLES / channels);
    let sample_count = (analyzed_frames * channels) as usize;
    let samples = if spec.sample_format == hound::SampleFormat::Float {
        reader
            .into_samples::<f32>()
            .take(sample_count)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|samples| {
                samples.len() == sample_count && samples.iter().all(|sample| sample.is_finite())
            })
    } else {
        let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
        reader
            .into_samples::<i32>()
            .take(sample_count)
            .map(|sample| sample.map(|value| value as f32 / scale))
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|samples| {
                samples.len() == sample_count && samples.iter().all(|sample| sample.is_finite())
            })
    };
    let Some(samples) = samples else {
        return Value::Null;
    };
    let analysis = float_dsp::analyze_interleaved(
        &samples,
        spec.channels,
        spec.sample_rate,
        float_dsp::AnalysisKind::Full,
    );
    let (sum, peak) = samples
        .iter()
        .fold((0.0f64, 0.0f64), |(sum, peak), sample| {
            (
                sum + f64::from(*sample).powi(2),
                peak.max(f64::from(sample.abs())),
            )
        });
    let rms = (sum / samples.len().max(1) as f64).sqrt();
    let description = analysis.spectrum.as_ref().map(|spectrum| format!("{:.1}s, {} Hz, {} ch, RMS {:.3}, peak {:.3}, spectral centroid {:.0} Hz, low {:.1} / low-mid {:.1} / mid {:.1} / high-mid {:.1} / high {:.1} dB; {} silence and {} clipping intervals", duration, spec.sample_rate, spec.channels, rms, peak, spectrum.centroid_hz, spectrum.bands.low_db, spectrum.bands.low_mid_db, spectrum.bands.mid_db, spectrum.bands.high_mid_db, spectrum.bands.high_db, analysis.diagnostics.as_ref().map_or(0, |d| d.silence.len()), analysis.diagnostics.as_ref().map_or(0, |d| d.clipping.len()))).unwrap_or_else(|| "Audio analysis unavailable".to_owned());
    json!({"duration_seconds": duration, "analyzed_seconds": analyzed_frames as f64 / f64::from(spec.sample_rate), "truncated": analyzed_frames < frames, "sample_rate": spec.sample_rate, "channels": spec.channels, "rms": rms, "peak": peak, "description": description, "analysis": analysis})
}

/// Searches indexed loops by semantic similarity and filename metadata.
pub(crate) fn search(config_dir: &Path, query: &str, limit: usize) -> Result<Value, String> {
    if query.trim().is_empty() || query.chars().count() > 4096 {
        return Err("query must contain 1 to 4096 characters".to_owned());
    }
    let _progress = request_refresh(config_dir, false);
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let index = read_index(&config_dir.join(INDEX_FILE));
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let approved = index
        .entries
        .iter()
        .filter(|item| is_approved_and_current(item, &approved_roots))
        .collect::<Vec<_>>();
    let query_embedding_result = query_embedding_for_search(
        &approved,
        crate::sound_embedding::active_audio_space_for(config_dir),
        || crate::sound_embedding::embed_text_for(config_dir, query),
    );
    let (query_embedding, query_embedding_error) = match query_embedding_result {
        Ok(embedding) => (embedding, None),
        Err(error) => (None, Some(error)),
    };
    let embedded_count = approved
        .iter()
        .filter(|item| item.embedding.is_some())
        .count();
    let approved_total = approved.len();
    let terms = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut ranked = approved.into_iter().cloned().map(|item| {
        let text = format!("{} {} {}", item.entry.name, item.entry.path, item.entry.tags.join(" ")).to_lowercase();
        let lexical = terms.iter().filter(|term| text.contains(term.as_str())).count() as f32 / terms.len().max(1) as f32;
        let semantic = query_embedding.as_ref().and_then(|query| item.embedding.as_ref().filter(|candidate| candidate.matches_space(&crate::sound_embedding::SoundEmbeddingSpace::from(query))).map(|candidate| query.vector.iter().zip(&candidate.vector).map(|(a,b)| a*b).sum::<f32>()));
        let score = semantic.map_or(lexical, |score| score * 0.85 + lexical * 0.15);
        json!({"id": item.entry.id, "name": item.entry.name, "path": item.entry.path, "folder": item.entry.folder, "tags": item.entry.tags, "score": score, "semantic": semantic.is_some(), "analysis": item.analysis})
    }).collect::<Vec<_>>();
    ranked.sort_by(|left, right| {
        right["score"]
            .as_f64()
            .partial_cmp(&left["score"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    ranked.retain(|item| {
        item["semantic"].as_bool().unwrap_or(false)
            || item["score"].as_f64().is_some_and(|score| score > 0.0)
    });
    ranked.truncate(limit.clamp(1, 100));
    let semantic_available = query_embedding.is_some();
    // Query embedding can take several seconds. Read the atomic state at the
    // end so callers can continue polling only while indexing is still active.
    let indexing = INDEXING.load(Ordering::Acquire) || REFRESH_REQUESTED.load(Ordering::Acquire);
    let (degrade_code, degrade_reason) = search_degradation(
        semantic_available,
        indexing,
        query_embedding_error.as_ref(),
        index.last_error.as_deref(),
    );
    Ok(
        json!({"query": query, "semantic_available": semantic_available, "degraded": !semantic_available, "degrade_code": degrade_code, "degrade_reason": degrade_reason, "results": ranked, "index": {"total": approved_total, "embedded": embedded_count, "indexing": indexing, "last_error": index.last_error}}),
    )
}

/// Returns a loop's analysis and source details without exposing its vector.
pub(crate) fn inspect(config_dir: &Path, id: &str) -> Result<Value, String> {
    let index = read_index(&config_dir.join(INDEX_FILE));
    let item = index
        .entries
        .into_iter()
        .find(|item| item.entry.id == id)
        .ok_or_else(|| "loop was not found in the approved library".to_owned())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let allowed = is_approved_loop_path(Path::new(&item.entry.path), &approved_roots);
    if !allowed {
        return Err("loop was not found in the approved library".to_owned());
    }
    if !stamp_matches(&item) {
        return Err("loop metadata is being refreshed; retry inspection shortly".to_owned());
    }
    Ok(
        json!({"id": item.entry.id, "name": item.entry.name, "path": item.entry.path, "folder": item.entry.folder, "tags": item.entry.tags, "analysis": item.analysis, "embedding_indexed": item.embedding.is_some()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static SEARCH_TEST_GUARD: Mutex<()> = Mutex::new(());

    struct RestoreTimeoutBackoff(Option<Instant>);

    impl RestoreTimeoutBackoff {
        fn clear() -> Self {
            let mut last = LAST_TIMEOUT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap();
            let prior = *last;
            *last = None;
            Self(prior)
        }
    }

    impl Drop for RestoreTimeoutBackoff {
        fn drop(&mut self) {
            if let Ok(mut last) = LAST_TIMEOUT.get_or_init(|| Mutex::new(None)).lock() {
                *last = self.0;
            }
        }
    }

    fn test_embedding() -> crate::sound_embedding::SoundEmbedding {
        let mut vector = vec![0.0; 768];
        vector[0] = 1.0;
        crate::sound_embedding::SoundEmbedding {
            space_profile: "float-sound-search-v1".to_owned(),
            vector,
            model_id: "google/embeddinggemma-2".to_owned(),
            revision: "914f7f89142e33e77833254d9c9b90c3cef7303b".to_owned(),
            dimensions: 768,
            normalization: "l2".to_owned(),
            prompt: None,
            preprocessing: Some("test".to_owned()),
        }
    }

    #[test]
    fn loop_analysis_reports_spectrum_and_sample_limits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("warm-bass.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..16_000 {
            let sample = (std::f32::consts::TAU * 110.0 * frame as f32 / 16_000.0).sin() * 0.25;
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let analysis = analyze_file(&path);
        assert_eq!(analysis["duration_seconds"], 1.0);
        assert_eq!(analysis["analyzed_seconds"], 1.0);
        assert_eq!(analysis["truncated"], false);
        let centroid = analysis["analysis"]["spectrum"]["centroid_hz"]
            .as_f64()
            .unwrap();
        assert!(
            (centroid - 110.0).abs() < 30.0,
            "unexpected spectral centroid: {centroid}"
        );
        assert!(
            analysis["description"]
                .as_str()
                .unwrap()
                .contains("spectral centroid")
        );
    }

    #[test]
    fn index_write_replaces_an_existing_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let index_path = directory.path().join(INDEX_FILE);
        let old_index = LoopIndex {
            version: INDEX_VERSION,
            entries: Vec::new(),
            last_error: Some("old snapshot".to_owned()),
        };
        let new_index = LoopIndex {
            version: INDEX_VERSION,
            entries: Vec::new(),
            last_error: Some("new snapshot".to_owned()),
        };

        write_index(&index_path, &old_index).unwrap();
        write_index(&index_path, &new_index).unwrap();

        assert_eq!(
            read_index(&index_path).last_error.as_deref(),
            Some("new snapshot")
        );
        assert!(
            !index_path
                .parent()
                .unwrap()
                .join("loop-index.pending.json")
                .exists()
        );
    }

    #[test]
    fn loop_results_with_no_lexical_or_semantic_score_are_removed() {
        let fallback = json!({"score": 0.0, "semantic": false});
        let relevant = json!({"score": -0.1, "semantic": true});
        let mut results = vec![fallback, relevant];
        results.retain(|item| {
            item["semantic"].as_bool().unwrap_or(false)
                || item["score"].as_f64().is_some_and(|score| score > 0.0)
        });
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["semantic"], true);
    }

    #[test]
    fn public_search_excludes_changed_file_snapshot_before_ranking() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("approved-loops");
        std::fs::create_dir(&root).unwrap();
        let audio_path = root.join("warm-bass-loop.wav");
        std::fs::write(&audio_path, b"current replacement bytes").unwrap();
        let settings_path = config_dir.join("settings.json");
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root.clone());
        std::fs::write(&settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();

        let stale = IndexedLoop {
            entry: LoopEntry {
                id: "stale-loop".to_owned(),
                name: "warm-bass-loop".to_owned(),
                path: audio_path.to_string_lossy().into_owned(),
                folder: root.to_string_lossy().into_owned(),
                tags: vec!["warm".to_owned(), "bass".to_owned()],
            },
            // Deliberately represent bytes from before the file was replaced.
            size: 1,
            modified_ns: 1,
            embedding: Some(test_embedding()),
            analysis: json!({"description":"stale audio analysis"}),
            embedding_failure: None,
        };
        let index_path = config_dir.join(INDEX_FILE);
        let index = LoopIndex {
            version: INDEX_VERSION,
            entries: vec![stale],
            last_error: None,
        };
        write_index(&index_path, &index).unwrap();

        // Prevent the search's normal refresh request from racing this snapshot
        // assertion; search still runs through the public API and validates the
        // on-disk index against the configured root and current file stamp.
        REFRESH_REQUESTED.store(false, Ordering::Release);
        INDEXING.store(true, Ordering::Release);
        let response = search(config_dir, "warm bass", 20).unwrap();
        INDEXING.store(false, Ordering::Release);
        REFRESH_REQUESTED.store(false, Ordering::Release);

        assert_eq!(response["results"].as_array().unwrap().len(), 0);
        assert_eq!(response["index"]["total"], 0);
    }

    #[test]
    fn query_embedding_failure_is_preserved_for_degraded_search() {
        let embedding = test_embedding();
        let item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: Some(embedding.clone()),
            analysis: Value::Null,
            embedding_failure: None,
        };
        let approved = [&item];
        let space = crate::sound_embedding::SoundEmbeddingSpace::from(&embedding);
        let failure = crate::sound_embedding::SoundEmbeddingError {
            code: "not_available".to_owned(),
            message: "local text model is unavailable".to_owned(),
        };
        let result = query_embedding_for_search(&approved, Ok(space), || Err(failure.clone()));
        let error = result.unwrap_err();
        let (code, reason) =
            search_degradation(false, false, Some(&error), Some("indexing: pending"));
        assert_eq!(code.as_deref(), Some("not_available"));
        assert_eq!(reason.as_deref(), Some("local text model is unavailable"));
    }

    #[test]
    fn timeout_is_a_terminal_worker_error_with_a_retry_cooldown() {
        assert!(is_terminal_worker_error("timeout"));
        assert!(is_terminal_worker_error("busy"));
        assert!(!is_terminal_worker_error("invalid_input"));
        assert!(retry_cooldown_active(
            Instant::now(),
            std::time::Duration::from_secs(300)
        ));
        assert!(!retry_cooldown_active(
            Instant::now() - std::time::Duration::from_secs(301),
            std::time::Duration::from_secs(300)
        ));
    }

    #[test]
    fn refresh_stops_after_the_first_timed_out_audio_batch() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_timeout = RestoreTimeoutBackoff::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("loops");
        std::fs::create_dir(&root).unwrap();
        for index in 0..8 {
            std::fs::write(
                root.join(format!("loop-{index}.wav")),
                b"invalid wav fixture",
            )
            .unwrap();
        }

        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let mut embed_calls = 0;
        let response = refresh_with_settings_using(config_dir, &settings, |_config_dir, chunk| {
            embed_calls += 1;
            (
                vec![None; chunk.len()],
                vec![None; chunk.len()],
                Some(crate::sound_embedding::SoundEmbeddingError {
                    code: "timeout".to_owned(),
                    message: "worker exceeded its test time limit".to_owned(),
                }),
            )
        })
        .unwrap();

        assert_eq!(response["total"], 8);
        assert_eq!(
            response["last_error"].as_str().unwrap().split(':').next(),
            Some("timeout")
        );
        assert_eq!(embed_calls, 1);
        let last_timeout = LAST_TIMEOUT.get().unwrap().lock().unwrap();
        assert!(
            last_timeout.is_some_and(|last| retry_cooldown_active(
                last,
                std::time::Duration::from_secs(300)
            ))
        );
    }

    #[test]
    fn embedding_index_retries_missing_vectors_and_rebuilds_changed_files_or_spaces() {
        let embedding = test_embedding();
        let mut item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: Some(embedding.clone()),
            analysis: Value::Null,
            embedding_failure: None,
        };
        let space = crate::sound_embedding::SoundEmbeddingSpace::from(&embedding);
        assert!(!needs_embedding_refresh(&item, 128, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 129, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 128, 11, Some(&space)));
        item.embedding = None;
        assert!(needs_embedding_refresh(&item, 128, 10, Some(&space)));
        item.embedding_failure = Some(EmbeddingFailureCache {
            code: "invalid_input".to_owned(),
            space: space_key(&space),
        });
        assert!(!needs_embedding_refresh(&item, 128, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 129, 10, Some(&space)));
        let other_space = crate::sound_embedding::SoundEmbeddingSpace {
            revision: "another-revision".to_owned(),
            ..space.clone()
        };
        assert!(needs_embedding_refresh(&item, 128, 10, Some(&other_space)));
    }

    #[test]
    fn changed_loop_stamp_is_not_current_for_search_or_inspection() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("loop.wav");
        std::fs::write(&path, b"first version").unwrap();
        let (size, modified_ns) = file_stamp(&path);
        let item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: path.to_string_lossy().into_owned(),
                folder: root.to_string_lossy().into_owned(),
                tags: vec![],
            },
            size,
            modified_ns,
            embedding: Some(test_embedding()),
            analysis: json!({"description":"old audio"}),
            embedding_failure: None,
        };
        let approved_roots = vec![root.canonicalize().unwrap()];
        assert!(is_approved_and_current(&item, &approved_roots));

        std::fs::write(&path, b"replacement audio with a different size").unwrap();
        assert!(!is_approved_and_current(&item, &approved_roots));
    }

    #[test]
    fn progress_snapshot_is_readable_before_the_full_index_finishes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("loop-index.json");
        let entry = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: None,
            analysis: json!({"description":"warm bass"}),
            embedding_failure: None,
        };
        let mut index = LoopIndex::default();
        publish_progress(&path, &mut index, std::slice::from_ref(&entry)).unwrap();
        assert_eq!(read_index(&path).entries.len(), 1);
        assert_eq!(
            read_index(&path).entries[0].analysis["description"],
            "warm bass"
        );
    }

    #[test]
    fn approved_root_check_uses_canonical_paths_and_rejects_symlink_escape() {
        let directory = tempfile::tempdir().unwrap();
        let approved = directory.path().join("approved");
        let outside = directory.path().join("outside.wav");
        std::fs::create_dir(&approved).unwrap();
        std::fs::write(approved.join("inside.wav"), b"wav").unwrap();
        std::fs::write(&outside, b"wav").unwrap();
        let root = approved.canonicalize().unwrap();
        assert!(is_approved_loop_path(
            &approved.join("inside.wav"),
            std::slice::from_ref(&root)
        ));
        assert!(!is_approved_loop_path(
            &outside,
            std::slice::from_ref(&root)
        ));
        let entries = approved_loop_entries(
            vec![
                LoopEntry {
                    id: "inside".to_owned(),
                    name: "inside".to_owned(),
                    path: approved.join("inside.wav").to_string_lossy().into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                },
                LoopEntry {
                    id: "outside".to_owned(),
                    name: "outside".to_owned(),
                    path: outside.to_string_lossy().into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                },
            ],
            std::slice::from_ref(&root),
        );
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["inside"]
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, approved.join("external-link.wav")).unwrap();
            assert!(!is_approved_loop_path(
                &approved.join("external-link.wav"),
                &[root]
            ));
            let symlink_entries = approved_loop_entries(
                vec![LoopEntry {
                    id: "symlink-escape".to_owned(),
                    name: "external-link".to_owned(),
                    path: approved
                        .join("external-link.wav")
                        .to_string_lossy()
                        .into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                }],
                &[approved.canonicalize().unwrap()],
            );
            assert!(symlink_entries.is_empty());
        }
    }
}
