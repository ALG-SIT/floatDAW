//! App-level settings schema and persistence utilities.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Root container for all application-level settings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    /// General application configuration.
    pub general: GeneralSettings,
    /// Audio engine hardware configuration.
    pub audio: AudioSettings,
    /// App-level media-library locations, never persisted into a project.
    #[serde(default)]
    pub library: LibrarySettings,
    /// Settings related to the AI assistant partner.
    #[serde(default)]
    pub ai: AiSettings,
    /// Recently opened projects shown by the project hub.
    #[serde(default)]
    pub recent_projects: Vec<RecentProject>,
    /// Plug-in discovery and enablement preferences.
    #[serde(default)]
    pub plugins: PluginSettings,
}

/// App-level plug-in discovery preferences, independent of any project.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginSettings {
    /// User-approved VST3 search paths.
    #[serde(default)]
    pub vst3_paths: Vec<std::path::PathBuf>,
    /// User-approved CLAP search paths.
    #[serde(default)]
    pub clap_paths: Vec<std::path::PathBuf>,
    /// Disabled stable backend-qualified identifiers.
    #[serde(default)]
    pub disabled: Vec<String>,
}

/// One project entry retained by the startup hub.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentProject {
    /// Absolute project path.
    pub path: std::path::PathBuf,
    /// Display name derived from the project filename.
    pub name: String,
    /// Last successful open time in Unix seconds.
    pub last_opened_unix: i64,
}

/// Settings related to the AI assistant partner.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AiSettings {
    /// Selected provider.
    pub provider: Option<crate::ai_provider::AiProviderKind>,
    /// Provider base endpoint URL.
    pub endpoint: Option<String>,
    /// Selected model ID.
    pub model: Option<String>,
    /// API timeout in seconds. Defaults to [`DEFAULT_AI_TIMEOUT_SECONDS`].
    pub timeout_seconds: Option<u32>,
    /// Consent flags for cloud API usage.
    pub cloud_consent: bool,
    /// Prefer TypeSafe Jev for fast typed prompt routing when configured.
    #[serde(default)]
    pub jev_enabled: bool,
    /// TypeSafe System One endpoint. Kept configurable for compatible gateways and tests.
    #[serde(default = "default_jev_endpoint")]
    pub jev_endpoint: String,
    /// TypeSafe System One model identifier.
    #[serde(default = "default_jev_model")]
    pub jev_model: String,
    /// Explicit permission to send the prompt and compact routing state to TypeSafe.
    #[serde(default)]
    pub jev_cloud_consent: bool,
}

fn default_jev_endpoint() -> String {
    "https://api.typesafe.ai/v1/systemone".to_owned()
}

fn default_jev_model() -> String {
    "jev-latest".to_owned()
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: None,
            endpoint: None,
            model: None,
            timeout_seconds: Some(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS),
            cloud_consent: false,
            jev_enabled: false,
            jev_endpoint: default_jev_endpoint(),
            jev_model: default_jev_model(),
            jev_cloud_consent: false,
        }
    }
}

/// Settings related to generic user preferences (e.g. language).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GeneralSettings {
    /// Primary interface language as a BCP 47 tag from [`SUPPORTED_LANGUAGES`], e.g. "ja" or "zh-Hant".
    pub language: String,
    /// Friendly or technical labels over the same actions and project data.
    #[serde(default)]
    pub terminology_mode: TerminologyMode,
}

/// Label resolution used by the progressive-disclosure UI.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminologyMode {
    /// Result-oriented labels such as brightness and space.
    #[default]
    Friendly,
    /// DAW terminology such as EQ and reverb.
    Technical,
}

/// App-level loop library settings.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LibrarySettings {
    /// User-approved folders recursively indexed for WAV loops.
    pub loop_folders: Vec<std::path::PathBuf>,
}

/// Public, serializable loop-library item. Importing it still uses normal media commands.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoopEntry {
    /// Stable path-derived identifier for UI selection.
    pub id: String,
    /// Filename without extension.
    pub name: String,
    /// Absolute user-approved source path.
    pub path: String,
    /// Root library folder containing this item.
    pub folder: String,
    /// Search terms derived from the filename.
    pub tags: Vec<String>,
}

/// Settings related to the CPAL audio output/input engine.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioSettings {
    /// CPAL device identifier (stable ID or name).
    pub output_device: Option<String>,
    /// Negotiated target sample rate.
    pub sample_rate: Option<u32>,
    /// Block size in frames (64 to 2048).
    pub buffer_size: Option<u32>,
    /// Default transient recording input source.
    pub default_input_device: Option<String>,
    /// Global default volume for the metronome click.
    pub metronome_volume: f32,
}

/// UI language codes accepted by the desktop frontend (`apps/desktop/src/i18n.tsx`).
pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "fr", "ja", "ko", "pt", "es", "da", "nl", "de", "it", "nb", "sv", "tr", "vi", "zh-Hans",
    "zh-Hant",
];

/// Maps a POSIX or BCP 47 locale (e.g. `pt_BR.UTF-8`, `zh-TW`) to a supported UI language.
///
/// Mirrors `resolveLanguage` in the frontend; unknown locales fall back to English.
pub fn language_from_locale(locale: &str) -> &'static str {
    let lower = locale.to_ascii_lowercase();
    let base = lower.split(['.', '@']).next().unwrap_or_default();
    let mut subtags = base.split(['-', '_']);
    let primary = subtags.next().unwrap_or_default();
    match primary {
        "zh" => {
            if subtags.any(|tag| matches!(tag, "hant" | "tw" | "hk" | "mo")) {
                "zh-Hant"
            } else {
                "zh-Hans"
            }
        }
        "no" | "nn" | "nb" => "nb",
        _ => SUPPORTED_LANGUAGES
            .iter()
            .copied()
            .find(|code| *code == primary)
            .unwrap_or("en"),
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        let lang = std::env::var("LANG")
            .map(|locale| language_from_locale(&locale).to_owned())
            .unwrap_or_else(|_| "en".to_owned());

        AppSettings {
            general: GeneralSettings {
                language: lang,
                terminology_mode: TerminologyMode::Friendly,
            },
            audio: AudioSettings {
                output_device: None,
                sample_rate: None,
                buffer_size: None,
                default_input_device: None,
                metronome_volume: 1.0,
            },
            library: LibrarySettings::default(),
            ai: AiSettings::default(),
            recent_projects: Vec::new(),
            plugins: PluginSettings::default(),
        }
    }
}

/// Recursively indexes user-approved WAV folders without mutating projects.
pub fn index_loop_library(settings: &AppSettings) -> Vec<LoopEntry> {
    let mut entries = Vec::new();
    for folder in &settings.library.loop_folders {
        collect_wav_entries(folder, folder, 0, &mut entries);
    }
    entries.sort_by_key(|entry| entry.name.to_lowercase());
    entries
}

fn collect_wav_entries(root: &Path, current: &Path, depth: u8, entries: &mut Vec<LoopEntry>) {
    if depth > 8 {
        return;
    }
    let Ok(children) = fs::read_dir(current) else {
        return;
    };
    for child in children.flatten() {
        let path = child.path();
        if path.is_dir() {
            collect_wav_entries(root, &path, depth + 1, entries);
            continue;
        }
        let is_wav = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("wav") || extension.eq_ignore_ascii_case("wave")
            });
        if !is_wav {
            continue;
        }
        let Some(path_string) = path.to_str().map(str::to_owned) else {
            continue;
        };
        let name = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("Loop")
            .to_owned();
        let tags = name
            .split(|character: char| !character.is_alphanumeric())
            .filter(|tag| !tag.is_empty())
            .map(str::to_lowercase)
            .collect();
        let id = format!("loop:{:016x}", stable_path_hash(path_string.as_bytes()));
        entries.push(LoopEntry {
            id,
            name,
            path: path_string,
            folder: root.to_string_lossy().into_owned(),
            tags,
        });
    }
}

fn stable_path_hash(bytes: &[u8]) -> u64 {
    // FNV-1a is deterministic across processes, unlike DefaultHasher.
    let mut value = 0xcbf29ce484222325_u64;
    for byte in bytes {
        value ^= u64::from(*byte);
        value = value.wrapping_mul(0x100000001b3);
    }
    value
}

/// Loads app settings from a JSON file, fallbacking to Default if not present.
pub fn load_settings(path: &Path) -> Result<AppSettings, String> {
    if !path.exists() {
        return Ok(AppSettings::default());
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&content).map_err(|e| e.to_string())
}

/// Carries fields owned by other lifecycles over from the stored settings.
///
/// Recent projects belong to the startup lifecycle and plug-in preferences to
/// `set_plugin_preferences`. A general settings save (from the settings panel or an
/// automation client) holds an older snapshot of both, so writing it verbatim would
/// silently drop a project opened or a plug-in disabled since that snapshot was read.
pub fn preserve_lifecycle_owned_fields(settings: &mut AppSettings, settings_path: &Path) {
    if let Ok(current) = load_settings(settings_path) {
        settings.recent_projects = current.recent_projects;
        settings.plugins = current.plugins;
    }
}

/// Helper to verify cloud consent from a persisted settings file.
pub fn verify_cloud_consent_from_path(settings_path: &Path) -> Result<(), String> {
    let settings = load_settings(settings_path)?;
    if !settings.ai.cloud_consent {
        return Err("Cloud AI consent not granted in AppSettings".to_string());
    }
    Ok(())
}

/// Atomically saves app settings to a JSON file.
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let content = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    // Write a sibling file and rename it over the target: a concurrent reader (or a crash
    // mid-write) must never observe a truncated settings.json, which would fail every later
    // load until the user repaired the file by hand.
    let file_name = path
        .file_name()
        .ok_or_else(|| "settings path has no file name".to_owned())?
        .to_string_lossy()
        .into_owned();
    let temporary = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = fs::write(&temporary, content).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_cloud_consent_helper_behavior() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");

        // 1. Missing file: default has consent false, must fail
        assert!(verify_cloud_consent_from_path(&path).is_err());

        // 2. Saved with consent false: must fail
        let mut settings = AppSettings::default();
        settings.ai.cloud_consent = false;
        save_settings(&path, &settings).unwrap();
        assert!(verify_cloud_consent_from_path(&path).is_err());

        // 3. Saved with consent true: must succeed
        settings.ai.cloud_consent = true;
        save_settings(&path, &settings).unwrap();
        assert!(verify_cloud_consent_from_path(&path).is_ok());
    }

    #[test]
    fn locale_maps_to_supported_language() {
        for (locale, expected) in [
            ("en_US.UTF-8", "en"),
            ("fr_CA.UTF-8", "fr"),
            ("ja_JP.UTF-8", "ja"),
            ("ko-KR", "ko"),
            ("pt_BR.UTF-8", "pt"),
            ("es_MX", "es"),
            ("da_DK", "da"),
            ("nl_NL", "nl"),
            ("de_DE@euro", "de"),
            ("it_IT", "it"),
            ("nb_NO.UTF-8", "nb"),
            ("nn_NO", "nb"),
            ("no", "nb"),
            ("sv_SE", "sv"),
            ("tr_TR", "tr"),
            ("vi_VN", "vi"),
            ("zh_CN.UTF-8", "zh-Hans"),
            ("zh-Hans-SG", "zh-Hans"),
            ("zh_TW.UTF-8", "zh-Hant"),
            ("zh-HK", "zh-Hant"),
            ("zh-Hant", "zh-Hant"),
            ("C", "en"),
            ("ru_RU", "en"),
            ("", "en"),
        ] {
            assert_eq!(language_from_locale(locale), expected, "{locale}");
        }
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let loaded = load_settings(&path).unwrap();
        assert_eq!(loaded, AppSettings::default());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let mut settings = AppSettings::default();
        settings.general.language = "ja".to_owned();
        settings.general.terminology_mode = TerminologyMode::Technical;
        settings.audio.output_device = Some("dev-1".to_owned());
        settings.audio.sample_rate = Some(96_000);
        settings.audio.buffer_size = Some(128);
        settings.audio.metronome_volume = 0.5;
        settings.library.loop_folders.push(dir.path().join("loops"));
        save_settings(&path, &settings).unwrap();
        let loaded = load_settings(&path).unwrap();
        assert_eq!(loaded, settings);
    }

    #[test]
    fn concurrent_reader_never_observes_a_partial_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.library.loop_folders = (0..4_000)
            .map(|index| dir.path().join(format!("loops-{index:05}")))
            .collect();
        save_settings(&path, &settings).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let path = path.clone();
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    save_settings(&path, &settings).unwrap();
                }
            })
        };
        let mut failures = 0;
        for _ in 0..300 {
            if load_settings(&path).is_err() {
                failures += 1;
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        writer.join().unwrap();
        assert_eq!(failures, 0, "reader saw a truncated settings.json");
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name() != "settings.json")
            .count();
        assert_eq!(leftovers, 0, "temporary files must not accumulate");
    }

    #[test]
    fn corrupt_file_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(load_settings(&path).is_err());
    }

    #[test]
    fn old_settings_without_new_fields_use_safe_defaults() {
        let encoded = r#"{
          "general": { "language": "en" },
          "audio": {
            "output_device": null,
            "sample_rate": null,
            "buffer_size": null,
            "default_input_device": null,
            "metronome_volume": 1.0
          }
        }"#;
        let settings: AppSettings = serde_json::from_str(encoded).unwrap();
        assert_eq!(settings.general.terminology_mode, TerminologyMode::Friendly);
        assert!(settings.library.loop_folders.is_empty());
        assert_eq!(settings.ai, AiSettings::default());
    }
}
