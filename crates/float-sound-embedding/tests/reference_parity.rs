//! Compares in-process vectors with `sentence-transformers` reference vectors.
//!
//! Needs the local model and a reference directory, so it is ignored by default:
//! `FLOAT_EMBEDDING_MODEL_DIR=<snapshot> FLOAT_EMBEDDING_REFERENCE_DIR=<dir> cargo test -p
//! float-sound-embedding --release -- --ignored`. The directory holds `a00.f32`... (16 kHz
//! preprocessed windows), `audio_ref.f32` and `text_ref.f32` (normalized reference rows).

use std::path::PathBuf;
use std::time::Instant;

use float_sound_embedding::{ComputeDevice, DevicePreference, EMBEDDING_DIMENSIONS, Embedder};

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

/// Agreement with the reference vectors: f32 paths match to rounding, fp16 to its precision.
const F32_FLOOR: f32 = 0.9999;
const FP16_FLOOR: f32 = 0.999;

fn min_cosine(vectors: &[Vec<f32>], reference: &[f32]) -> f32 {
    vectors
        .iter()
        .enumerate()
        .map(|(index, vector)| {
            cosine(
                vector,
                &reference[index * EMBEDDING_DIMENSIONS..][..EMBEDDING_DIMENSIONS],
            )
        })
        .fold(f32::INFINITY, f32::min)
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
        // DirectML runs the fp16 export, and so does the CPU when only fp16 graphs are present
        // (what the app downloads on Windows); every other path computes in f32.
        let fp16_only = model_dir.join("onnx/model_fp16.onnx").is_file()
            && !model_dir.join("onnx/model.onnx").is_file();
        let floor = if device == ComputeDevice::DirectMl || fp16_only {
            FP16_FLOOR
        } else {
            F32_FLOOR
        };
        let audio = min_cosine(&vectors, &audio_reference);
        let queries = QUERIES
            .iter()
            .map(|query| embedder.embed_query(query).unwrap().0)
            .collect::<Vec<_>>();
        let text = min_cosine(&queries, &text_reference);
        eprintln!(
            "{}: load {loaded:?}, audio {per_file:?} per file, min cos audio {audio:.6} text {text:.6}",
            device.name()
        );
        if let Some(error) = embedder.gpu_error() {
            eprintln!("GPU unavailable: {error}");
        }
        assert!(audio > floor, "audio on {device:?}: {audio}");
        assert!(text > floor, "queries on {device:?}: {text}");
        if preference == DevicePreference::Auto {
            embedder.ensure_gpu_streams(2).unwrap();
            let started = Instant::now();
            let (vectors, _) = embedder.embed_audio(&slices).unwrap();
            let per_file = started.elapsed() / windows.len() as u32;
            let audio = min_cosine(&vectors, &audio_reference);
            eprintln!("two GPU streams: audio {per_file:?} per file, min cos {audio:.6}");
            assert!(audio > floor, "audio on two streams: {audio}");
        }
    }
}
