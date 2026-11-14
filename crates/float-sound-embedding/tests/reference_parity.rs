//! Compares in-process vectors with `sentence-transformers` reference vectors.
//!
//! Needs the local model and a reference directory, so it is ignored by default:
//! `FLOAT_EMBEDDING_MODEL_DIR=<snapshot> FLOAT_EMBEDDING_REFERENCE_DIR=<dir> cargo test -p
//! float-sound-embedding --release -- --ignored`. The directory holds `a00.f32`... (16 kHz
//! preprocessed windows), `audio_ref.f32` and `text_ref.f32` (normalized reference rows).

use std::path::PathBuf;
use std::time::Instant;

use float_sound_embedding::{DevicePreference, EMBEDDING_DIMENSIONS, Embedder};

const QUERIES: [&str; 4] = [
    "punchy drum loop",
    "dark cinematic pad",
    "808 bass",
    "明るいピアノ",
];

fn read_f32(path: PathBuf) -> Vec<f32> {
    std::fs::read(path)
        .unwrap()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| f32::from_le_bytes(*bytes))
        .collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
#[ignore = "needs the local EmbeddingGemma 2 model and reference vectors"]
fn vectors_match_the_reference_on_every_device() {
    let model_dir = PathBuf::from(std::env::var("FLOAT_EMBEDDING_MODEL_DIR").unwrap());
    let reference = PathBuf::from(std::env::var("FLOAT_EMBEDDING_REFERENCE_DIR").unwrap());
    let windows = (0..)
        .map(|index| reference.join(format!("a{index:02}.f32")))
        .take_while(|path| path.is_file())
        .map(read_f32)
        .collect::<Vec<_>>();
    let audio_reference = read_f32(reference.join("audio_ref.f32"));
    let text_reference = read_f32(reference.join("text_ref.f32"));
    for preference in [DevicePreference::Auto, DevicePreference::Cpu] {
        let started = Instant::now();
        let mut embedder = Embedder::load(&model_dir, preference).unwrap();
        let loaded = started.elapsed();
        let slices = windows.iter().map(Vec::as_slice).collect::<Vec<_>>();
        // The first call compiles GPU kernels; time steady-state throughput.
        embedder.embed_audio(&slices[..2]).unwrap();
        let started = Instant::now();
        let (vectors, device) = embedder.embed_audio(&slices).unwrap();
        let per_file = started.elapsed() / windows.len() as u32;
        for (index, vector) in vectors.iter().enumerate() {
            let expected = &audio_reference[index * EMBEDDING_DIMENSIONS..][..EMBEDDING_DIMENSIONS];
            assert!(
                cosine(vector, expected) > 0.9999,
                "audio {index} on {device:?}"
            );
        }
        for (index, query) in QUERIES.iter().enumerate() {
            let (vector, _) = embedder.embed_query(query).unwrap();
            let expected = &text_reference[index * EMBEDDING_DIMENSIONS..][..EMBEDDING_DIMENSIONS];
            assert!(
                cosine(&vector, expected) > 0.9999,
                "query {query} on {device:?}"
            );
        }
        eprintln!(
            "{}: load {loaded:?}, audio {per_file:?} per file",
            device.name()
        );
        if let Some(error) = embedder.gpu_error() {
            eprintln!("GPU unavailable: {error}");
        }
        if preference == DevicePreference::Auto {
            embedder.ensure_gpu_streams(2).unwrap();
            let started = Instant::now();
            let (vectors, _) = embedder.embed_audio(&slices).unwrap();
            let per_file = started.elapsed() / windows.len() as u32;
            for (index, vector) in vectors.iter().enumerate() {
                let expected =
                    &audio_reference[index * EMBEDDING_DIMENSIONS..][..EMBEDDING_DIMENSIONS];
                assert!(
                    cosine(vector, expected) > 0.9999,
                    "audio {index} on two streams"
                );
            }
            eprintln!("two GPU streams: audio {per_file:?} per file");
        }
    }
}
