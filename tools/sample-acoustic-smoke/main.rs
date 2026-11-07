//! Offline smoke runner using the actual desktop index/settings/embedding source.
//! Only the unrelated engine/AI settings types are supplied without the desktop shell.
#![allow(dead_code)]
extern crate self as float_engine;
#[path = "../../crates/float-engine/src/master_output.rs"]
mod master_output;
pub use master_output::{MasterOutputMapping, MasterOutputMode};
mod ai_provider {
    use serde::{Deserialize, Serialize};
    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum AiProviderKind {
        Ollama,
        LmStudio,
        Gemini,
    }
}
#[path = "../../apps/desktop/src-tauri/src/loop_search.rs"]
mod loop_search;
#[path = "../../apps/desktop/src-tauri/src/sample_musical.rs"]
mod sample_musical;
#[path = "../../apps/desktop/src-tauri/src/settings.rs"]
mod settings;
#[path = "../../apps/desktop/src-tauri/src/sound_embedding.rs"]
mod sound_embedding;
use serde_json::{Value, json};

fn main() {
    let config = std::path::PathBuf::from(
        std::env::var_os("FLOAT_CONFIG_DIR").expect("set an exclusive new FLOAT_CONFIG_DIR"),
    );
    // Refuse existing directories: never use a real user config or library.
    std::fs::create_dir(&config).expect("FLOAT_CONFIG_DIR must not already exist");
    let root = config.join("owned-fixtures");
    std::fs::create_dir(&root).unwrap();
    for (name, seconds) in [
        ("synthetic-loop.wav", 8),
        ("synthetic-short.wav", 1),
        ("silence.wav", 4),
    ] {
        let mut writer = hound::WavWriter::create(
            root.join(name),
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for i in 0..16000 * seconds {
            let t = i as f64 / 16000.0;
            let phase = (t * 2.0) % 1.0;
            let sound = if name == "silence.wav" {
                0.0
            } else {
                let chord = [220.0, 261.6256, 329.6276]
                    .iter()
                    .map(|f| (std::f64::consts::TAU * f * t).sin())
                    .sum::<f64>()
                    / 12.0;
                chord * (0.5 + 0.5 * (-phase * 5.0).exp())
                    + (std::f64::consts::TAU * 65.0 * t).sin() * (-phase * 30.0).exp() * 0.45
            };
            writer.write_sample((sound * 32767.0) as i16).unwrap();
        }
        writer.finalize().unwrap();
    }
    let mut settings = settings::AppSettings::default();
    settings.library.loop_folders.push(root);
    settings::save_settings(&config.join("settings.json"), &settings).unwrap();
    let start = std::time::Instant::now();
    let first = loop_search::refresh(&config).unwrap();
    let cold_seconds = start.elapsed().as_secs_f64();
    let index_path = config.join("sound-library/loop-index.json");
    let first_index: Value = serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
    let entries = first_index["entries"].as_array().unwrap();
    let target = entries
        .iter()
        .find(|e| e["entry"]["name"] == "synthetic-loop")
        .unwrap();
    assert_eq!(
        target["analysis"]["acoustic_candidates"]["status"], "candidate",
        "real model must produce candidates for this smoke"
    );
    // Simulate only a tag revision invalidation: exact audio vector and label cache survive.
    let mut invalidated = first_index.clone();
    for entry in invalidated["entries"].as_array_mut().unwrap() {
        entry["analysis"]["acoustic_candidates"]["tag_version"] = json!(0);
    }
    std::fs::write(&index_path, serde_json::to_vec(&invalidated).unwrap()).unwrap();
    let cache_path = config.join("sound-library/acoustic-label-vectors.json");
    let label_bytes = std::fs::read(&cache_path).unwrap();
    let label_modified = std::fs::metadata(&cache_path).unwrap().modified().unwrap();
    let start = std::time::Instant::now();
    let second = loop_search::refresh(&config).unwrap();
    let retag_seconds = start.elapsed().as_secs_f64();
    assert_eq!(second["embedded"], 0);
    assert_eq!(std::fs::read(&cache_path).unwrap(), label_bytes);
    assert_eq!(
        std::fs::metadata(&cache_path).unwrap().modified().unwrap(),
        label_modified,
        "retag must read cached labels, not infer and rewrite them"
    );
    let second_index: Value = serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
    for (a, b) in entries
        .iter()
        .zip(second_index["entries"].as_array().unwrap())
    {
        assert_eq!(a["embedding"], b["embedding"]);
    }
    let label = target["analysis"]["acoustic_candidates"]["genre"][0]["label"]
        .as_str()
        .unwrap();
    let filters = sample_musical::SampleFilters {
        genre: Some(label.into()),
        ..Default::default()
    };
    let browse = loop_search::search_filtered(&config, "", 1, &filters).unwrap();
    assert_eq!(browse["results"][0]["name"], "synthetic-loop");
    let id = browse["results"][0]["id"].as_str().unwrap();
    let inspect = loop_search::inspect(&config, id).unwrap();
    println!("{}",serde_json::to_string_pretty(&json!({"fixture":"owned synthetic chord and pulses, NOT human-labelled truth", "first_refresh":first,"cold_seconds":cold_seconds,"retag_refresh":second,"retag_seconds":retag_seconds,"device":sound_embedding::last_embedding_device(),"label_cache_bytes":label_bytes.len(),"candidates":inspect["analysis"]["acoustic_candidates"],"filter_browse":browse["results"],"all_statuses":entries.iter().map(|e| json!({"name":e["entry"]["name"],"tag":e["analysis"]["acoustic_candidates"]})).collect::<Vec<_>>()})).unwrap());
}
