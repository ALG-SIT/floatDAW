//! Downloads the local EmbeddingGemma 2 model when the user asks for it.
//!
//! A fresh install has no model, so sound search runs on tempo/key metadata only. The files
//! of the pinned revision are fetched from Hugging Face into the hub cache the runtime reads,
//! checked against the sizes and SHA-256 digests below, and only then published: everything
//! goes to `<revision>.partial` first and is renamed to `<revision>` once complete, so a
//! half-finished download is never mistaken for an installed model. Interrupted files keep
//! their `.part` and resume with an HTTP range request.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::sound_embedding::{ModelLocation, default_model, model_location};

/// One file of the pinned model revision.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModelFile {
    pub path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// candle reads the safetensors checkpoint (`google/embeddinggemma-2`).
#[cfg(not(windows))]
const MODEL_FILES: &[ModelFile] = &[
    ModelFile {
        path: "config.json",
        size: 4_455,
        sha256: "b8f1e9931b57fbc054acdb445c41765d55b0074c58d145fa82839941ad1b5bb3",
    },
    ModelFile {
        path: "config_sentence_transformers.json",
        size: 1_565,
        sha256: "031e56a498d33c349ab489a21885bcfe25b4fcba841149dc99e1e90d4a7c28f5",
    },
    ModelFile {
        path: "processor_config.json",
        size: 1_788,
        sha256: "168f6a08522f3ce5dea596d94d003af2fd691742d4f41fe1f9d8cce76bfbf69c",
    },
    ModelFile {
        path: "tokenizer.json",
        size: 32_170_510,
        sha256: "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4",
    },
    ModelFile {
        path: "model.safetensors",
        size: 1_488_915_288,
        sha256: "197a32965d4b1105faf060417baa899e193fb73cd401f42ec9295234d5553d79",
    },
];

/// ONNX Runtime reads the fp16 export (`onnx-community/embeddinggemma-2-ONNX`); it runs on
/// DirectML and, slower, on the CPU, so the fp32 graphs are not needed.
#[cfg(windows)]
const MODEL_FILES: &[ModelFile] = &[
    ModelFile {
        path: "config.json",
        size: 5_031,
        sha256: "8d011bfe08b5e345bbe0b81e5c6fd02c381920b345b986047bc2a33ce7b90d1d",
    },
    ModelFile {
        path: "config_sentence_transformers.json",
        size: 1_565,
        sha256: "031e56a498d33c349ab489a21885bcfe25b4fcba841149dc99e1e90d4a7c28f5",
    },
    ModelFile {
        path: "processor_config.json",
        size: 1_788,
        sha256: "168f6a08522f3ce5dea596d94d003af2fd691742d4f41fe1f9d8cce76bfbf69c",
    },
    ModelFile {
        path: "tokenizer.json",
        size: 32_170_510,
        sha256: "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4",
    },
    ModelFile {
        path: "onnx/audio_encoder_fp16.onnx",
        size: 211_381,
        sha256: "06237e04855d57053c3880f70f2575016dec1b1ce22f262fa76c6bd010616799",
    },
    ModelFile {
        path: "onnx/audio_encoder_fp16.onnx_data",
        size: 586_694_912,
        sha256: "3a9417444f3cb7bb868525b66859cc1d4b7a00128ea0b111f7aee2843739cd3b",
    },
    ModelFile {
        path: "onnx/model_fp16.onnx",
        size: 425_780,
        sha256: "a49e227d7e0e5f4ee606d79879d084264366367bc6318f344ab179e35d4fd6a4",
    },
    ModelFile {
        path: "onnx/model_fp16.onnx_data",
        size: 542_085_120,
        sha256: "b9dbe09415d77c8686ba6e216a244086f4ada1608238c13f2bfaa587ba627207",
    },
];

const HUB_URL: &str = "https://huggingface.co";

#[derive(Default)]
struct Progress {
    running: bool,
    downloaded: u64,
    error: Option<String>,
}

static PROGRESS: Mutex<Progress> = Mutex::new(Progress {
    running: false,
    downloaded: 0,
    error: None,
});

fn progress() -> std::sync::MutexGuard<'static, Progress> {
    PROGRESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn total_bytes(files: &[ModelFile]) -> u64 {
    files.iter().map(|file| file.size).sum()
}

/// `installed`, or whether the app can download the model, and how far a download has got.
pub(crate) fn status(config_dir: &Path) -> Value {
    let location = model_location(config_dir);
    let (model_id, revision) = default_model();
    let progress = progress();
    json!({
        "installed": matches!(location, Ok(ModelLocation::Installed)),
        "downloadable": matches!(location, Ok(ModelLocation::Missing { .. })),
        "downloading": progress.running,
        "downloaded_bytes": progress.downloaded,
        "total_bytes": total_bytes(MODEL_FILES),
        "error": progress.error,
        "model_id": model_id,
        "revision": revision,
    })
}

/// Starts the download in the background unless the model is present or already coming.
pub(crate) fn start(config_dir: &Path) -> Result<Value, String> {
    let snapshot = match model_location(config_dir).map_err(|error| error.to_string())? {
        ModelLocation::Installed => return Ok(status(config_dir)),
        ModelLocation::Unmanaged => {
            return Err("the sound-search model is configured outside the app".to_owned());
        }
        ModelLocation::Missing { snapshot } => snapshot,
    };
    {
        let mut progress = progress();
        if progress.running {
            drop(progress);
            return Ok(status(config_dir));
        }
        *progress = Progress {
            running: true,
            downloaded: 0,
            error: None,
        };
    }
    let refresh_dir = config_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("float-model-download".to_owned())
        .spawn(move || {
            let (model_id, revision) = default_model();
            let base = format!("{HUB_URL}/{model_id}/resolve/{revision}");
            let result = download_snapshot(&base, &snapshot, MODEL_FILES, &|done| {
                progress().downloaded = done;
            });
            let mut progress = progress();
            progress.running = false;
            match result {
                Ok(()) => {
                    drop(progress);
                    // Embed the loops that were indexed without vectors while the model was missing.
                    crate::loop_search::request_refresh(&refresh_dir, true);
                }
                Err(error) => progress.error = Some(error),
            }
        });
    if spawned.is_err() {
        let mut progress = progress();
        progress.running = false;
        progress.error = Some("could not start the download".to_owned());
    }
    Ok(status(config_dir))
}

/// Downloads `files` into `<snapshot>.partial` and renames it to `snapshot` once all verify.
fn download_snapshot(
    base_url: &str,
    snapshot: &Path,
    files: &[ModelFile],
    on_progress: &dyn Fn(u64),
) -> Result<(), String> {
    let staging = snapshot.with_extension("partial");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start the download: {error}"))?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("float-daw/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|error| format!("could not start the download: {error}"))?;
    let mut completed = 0;
    for file in files {
        let destination = staging.join(file.path);
        if !destination.is_file() {
            let url = format!("{base_url}/{}", file.path);
            runtime.block_on(download_file(
                &client,
                &url,
                &destination,
                *file,
                &|bytes| {
                    on_progress(completed + bytes);
                },
            ))?;
        }
        completed += file.size;
        on_progress(completed);
    }
    std::fs::rename(&staging, snapshot)
        .map_err(|error| format!("could not install the model: {error}"))
}

/// Fetches one file to `destination`, resuming `<destination>.part` and verifying it.
async fn download_file(
    client: &reqwest::Client,
    url: &str,
    destination: &Path,
    file: ModelFile,
    on_progress: &dyn Fn(u64),
) -> Result<(), String> {
    let name = file.path;
    let part = part_path(destination);
    if let Some(parent) = part.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("{name}: {error}"))?;
    }
    let mut hasher = Sha256::new();
    let mut written =
        hash_existing(&part, file.size, &mut hasher).map_err(|error| format!("{name}: {error}"))?;
    if written < file.size {
        written = fetch(
            client,
            url,
            &part,
            written,
            file.size,
            &mut hasher,
            on_progress,
        )
        .await
        .map_err(|error| format!("{name}: {error}"))?;
    }
    let digest = hex(&hasher.finalize());
    if written != file.size || digest != file.sha256 {
        // A complete but wrong file cannot be resumed into a right one.
        let _ = std::fs::remove_file(&part);
        return Err(format!(
            "{name}: downloaded file does not match the expected checksum"
        ));
    }
    std::fs::rename(&part, destination).map_err(|error| format!("{name}: {error}"))
}

/// Appends the bytes after `written` to `part` (or rewrites it when the server ignores the
/// range) and returns the new length.
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    part: &Path,
    mut written: u64,
    size: u64,
    hasher: &mut Sha256,
    on_progress: &dyn Fn(u64),
) -> Result<u64, String> {
    let mut request = client.get(url);
    if written > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={written}-"));
    }
    let mut response = request.send().await.map_err(|error| error.to_string())?;
    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if !resumed && !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    if !resumed {
        // The server sent the whole file; start over.
        written = 0;
        *hasher = Sha256::new();
    }
    let mut output = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(part)
        .map_err(|error| error.to_string())?;
    on_progress(written);
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        written += chunk.len() as u64;
        if written > size {
            break;
        }
        output
            .write_all(&chunk)
            .map_err(|error| error.to_string())?;
        hasher.update(&chunk);
        on_progress(written);
    }
    output.flush().map_err(|error| error.to_string())?;
    Ok(written)
}

fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    destination.with_file_name(name)
}

/// Feeds an interrupted `.part` into `hasher`; drops it when it is longer than the file.
fn hash_existing(part: &Path, size: u64, hasher: &mut Sha256) -> std::io::Result<u64> {
    let mut input = match std::fs::File::open(part) {
        Ok(input) => input,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    if input.metadata()?.len() > size {
        drop(input);
        std::fs::remove_file(part)?;
        return Ok(0);
    }
    let mut buffer = vec![0; 1 << 20];
    let mut total = 0;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(total);
        }
        hasher.update(&buffer[..read]);
        total += read as u64;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Serves `body` for every GET, honouring `Range: bytes=N-`, and records range starts.
    fn serve(body: Vec<u8>) -> (String, Arc<Mutex<Vec<u64>>>, Arc<AtomicUsize>) {
        serve_files(vec![(String::new(), body)])
    }

    /// Serves the body whose path suffix matches the request (empty suffix matches anything).
    fn serve_files(
        bodies: Vec<(String, Vec<u8>)>,
    ) -> (String, Arc<Mutex<Vec<u64>>>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(AtomicUsize::new(0));
        let (seen, count) = (ranges.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut start = 0;
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let target = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                let body = &bodies
                    .iter()
                    .find(|(suffix, _)| target.ends_with(suffix.as_str()))
                    .unwrap()
                    .1;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        start = value.trim().trim_end_matches('-').parse().unwrap();
                    }
                }
                seen.lock().unwrap().push(start);
                let slice = &body[start as usize..];
                let status = if start > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(slice).unwrap();
            }
        });
        (format!("http://{address}"), ranges, requests)
    }

    fn file_for(body: &[u8], path: &'static str) -> ModelFile {
        ModelFile {
            path,
            size: body.len() as u64,
            sha256: Box::leak(hex(&Sha256::digest(body)).into_boxed_str()),
        }
    }

    #[test]
    fn downloads_verifies_and_publishes_the_snapshot() {
        let body = (0..200_000u32).map(|value| value as u8).collect::<Vec<_>>();
        let (url, ranges, _) = serve_files(vec![
            ("/onnx/weights.bin".into(), body.clone()),
            ("/config.json".into(), b"{}".to_vec()),
        ]);
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("snapshots").join("rev");
        let files = [
            file_for(&body, "onnx/weights.bin"),
            file_for(b"{}", "config.json"),
        ];
        let seen = Mutex::new(Vec::new());
        download_snapshot(&url, &snapshot, &files, &|done| {
            seen.lock().unwrap().push(done)
        })
        .unwrap();
        assert_eq!(
            std::fs::read(snapshot.join("onnx/weights.bin")).unwrap(),
            body
        );
        assert_eq!(std::fs::read(snapshot.join("config.json")).unwrap(), b"{}");
        assert!(!snapshot.with_extension("partial").exists());
        assert_eq!(*ranges.lock().unwrap(), [0, 0]);
        assert_eq!(seen.lock().unwrap().last(), Some(&(body.len() as u64 + 2)));
    }

    #[test]
    fn resumes_an_interrupted_file_with_a_range_request() {
        let body = (0..100_000u32)
            .map(|value| (value * 7) as u8)
            .collect::<Vec<_>>();
        let (url, ranges, _) = serve(body.clone());
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("rev");
        let staging = snapshot.with_extension("partial");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("weights.bin.part"), &body[..40_000]).unwrap();
        download_snapshot(&url, &snapshot, &[file_for(&body, "weights.bin")], &|_| {}).unwrap();
        assert_eq!(std::fs::read(snapshot.join("weights.bin")).unwrap(), body);
        assert_eq!(*ranges.lock().unwrap(), [40_000]);
    }

    #[test]
    fn a_wrong_checksum_keeps_the_model_unpublished() {
        let body = vec![1u8; 10_000];
        let (url, _, _) = serve(body.clone());
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("rev");
        let mut file = file_for(&body, "weights.bin");
        file.sha256 = "0000000000000000000000000000000000000000000000000000000000000000";
        let error = download_snapshot(&url, &snapshot, &[file], &|_| {}).unwrap_err();
        assert!(error.contains("checksum"), "{error}");
        assert!(!snapshot.exists());
        assert!(
            !snapshot
                .with_extension("partial")
                .join("weights.bin.part")
                .exists()
        );
    }

    #[test]
    fn a_complete_but_corrupt_part_is_dropped_without_a_request() {
        let body = vec![3u8; 4_000];
        let (url, _, requests) = serve(body.clone());
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("rev");
        let staging = snapshot.with_extension("partial");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("weights.bin.part"), vec![4u8; 4_000]).unwrap();
        let file = file_for(&body, "weights.bin");
        assert!(download_snapshot(&url, &snapshot, &[file], &|_| {}).is_err());
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        // The retry starts from scratch and succeeds.
        download_snapshot(&url, &snapshot, &[file], &|_| {}).unwrap();
        assert_eq!(std::fs::read(snapshot.join("weights.bin")).unwrap(), body);
    }

    #[test]
    fn verified_files_are_not_downloaded_again() {
        let body = vec![9u8; 5_000];
        let (url, _, requests) = serve(body.clone());
        let root = tempfile::tempdir().unwrap();
        let snapshot = root.path().join("rev");
        let staging = snapshot.with_extension("partial");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("done.bin"), &body).unwrap();
        let files = [file_for(&body, "done.bin"), file_for(&body, "next.bin")];
        download_snapshot(&url, &snapshot, &files, &|_| {}).unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert!(snapshot.join("next.bin").is_file());
    }

    #[test]
    fn manifest_matches_the_pinned_revision_layout() {
        assert!(
            MODEL_FILES
                .iter()
                .all(|file| file.sha256.len() == 64 && file.size > 0)
        );
        assert!(MODEL_FILES.iter().any(|file| file.path == "tokenizer.json"));
        #[cfg(windows)]
        assert!(
            MODEL_FILES
                .iter()
                .any(|file| file.path == "onnx/model_fp16.onnx")
        );
        #[cfg(not(windows))]
        assert!(
            MODEL_FILES
                .iter()
                .any(|file| file.path == "model.safetensors")
        );
    }
}
