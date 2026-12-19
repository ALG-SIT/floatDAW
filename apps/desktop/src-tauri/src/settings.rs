//! App-level settings schema and persistence utilities.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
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

/// A user-named compatible connection. The provider identity contains no secret.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NamedAiConnection {
    /// Name displayed when starting a conversation.
    pub name: String,
    /// Compatible provider identity and base URL.
    pub provider: crate::ai_provider::AiProviderKind,
}

/// Settings related to the AI assistant partner.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AiSettings {
    /// Registered compatible services.
    #[serde(default)]
    pub connections: Vec<NamedAiConnection>,
    /// Local address overrides, independently of the last chosen service.
    #[serde(default)]
    pub local_endpoints: std::collections::BTreeMap<String, String>,
    /// Selected provider.
    pub provider: Option<crate::ai_provider::AiProviderKind>,
    /// Provider base endpoint URL.
    pub endpoint: Option<String>,
    /// Selected model ID.
    pub model: Option<String>,
    /// Retired: AI requests have no time limit. Older settings files may still
    /// contain a value; it is read and ignored.
    pub timeout_seconds: Option<u32>,
    /// Let reasoning-capable models think before answering in Partner runs.
    /// The reasoning is streamed to the Partner panel as it is generated.
    #[serde(default)]
    pub partner_reasoning: bool,
    /// Optional level; older enabled settings use medium.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_effort: Option<crate::ai_tools::PartnerEffort>,
}

/// Settings related to generic user preferences (e.g. language).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GeneralSettings {
    /// Primary interface language as a BCP 47 tag from [`SUPPORTED_LANGUAGES`], e.g. "ja" or "zh-Hant".
    pub language: String,
    /// Friendly or technical labels over the same actions and project data.
    #[serde(default)]
    pub terminology_mode: TerminologyMode,
    /// Light/dark appearance; `system` follows the OS setting.
    #[serde(default)]
    pub theme: ThemePreference,
    /// 新規MIDIトラックに自動で入れる内蔵楽器のID（例: `float.piano`）。
    /// `None` は「なし」（空のMIDIトラック）。操作レベルが「詳細」のときだけ使い、
    /// 「かんたん」は常にピアノ。旧設定ファイルには無いので `None` で読む。
    #[serde(default)]
    pub default_instrument: Option<String>,
}

/// Color theme preference resolved by the frontend (`apps/desktop/src/theme.ts`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Follow the OS light/dark appearance.
    #[default]
    System,
    /// Always use the light palette.
    Light,
    /// Always use the dark palette.
    Dark,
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
    /// Physical output channels for the stereo master.
    #[serde(default)]
    pub master_output: float_engine::MasterOutputMapping,
    /// Negotiated target sample rate.
    pub sample_rate: Option<u32>,
    /// Block size in frames (64 to 2048).
    pub buffer_size: Option<u32>,
    /// Default transient recording input source.
    pub default_input_device: Option<String>,
    /// Global default volume for the metronome click.
    pub metronome_volume: f32,
}

/// Reject invalid hardware channel assignments before changing the audio host.
pub fn validate_audio_settings(audio: &AudioSettings) -> Result<(), String> {
    audio
        .master_output
        .required_channels()
        .ok_or_else(|| "Invalid master output channel".to_owned())
        .map(|_| ())
}

impl AudioSettings {
    /// Resolves an explicit rate request, preserving the project rate when unset.
    /// Startup and later device/buffer changes use the same rule.
    pub fn sample_rate_for_project(&self, project_rate: u32) -> u32 {
        self.sample_rate.unwrap_or(project_rate)
    }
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
                theme: ThemePreference::System,
                default_instrument: None,
            },
            audio: AudioSettings {
                output_device: None,
                master_output: float_engine::MasterOutputMapping::default(),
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
    let mut walker = LoopLibraryWalker::default();
    for folder in &settings.library.loop_folders {
        let Ok(canonical_root) = folder.canonicalize() else {
            continue;
        };
        walker.collect(folder, folder, &canonical_root, &canonical_root, 0);
    }
    walker
        .entries
        .sort_by_key(|entry| entry.name.to_lowercase());
    walker.entries
}

#[derive(Default)]
struct LoopLibraryWalker {
    entries: Vec<LoopEntry>,
    visited_directories: std::collections::HashMap<std::path::PathBuf, u8>,
    visited_files: std::collections::HashSet<std::path::PathBuf>,
}

impl LoopLibraryWalker {
    fn collect(
        &mut self,
        root: &Path,
        current: &Path,
        canonical_root: &Path,
        canonical_current: &Path,
        depth: u8,
    ) {
        if depth > 8 || !canonical_current.starts_with(canonical_root) {
            return;
        }
        if self
            .visited_directories
            .get(canonical_current)
            .is_some_and(|previous_depth| *previous_depth <= depth)
        {
            return;
        }
        self.visited_directories
            .insert(canonical_current.to_path_buf(), depth);
        let Ok(children) = fs::read_dir(current) else {
            return;
        };
        for child in children.flatten() {
            let path = child.path();
            if path.is_dir() {
                let Ok(canonical_directory) = path.canonicalize() else {
                    continue;
                };
                if canonical_directory.starts_with(canonical_root) {
                    self.collect(root, &path, canonical_root, &canonical_directory, depth + 1);
                }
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
            let Ok(canonical_file) = path.canonicalize() else {
                continue;
            };
            if !canonical_file.starts_with(canonical_root)
                || !self.visited_files.insert(canonical_file)
            {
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
            self.entries.push(LoopEntry {
                id,
                name,
                path: path_string,
                folder: root.to_string_lossy().into_owned(),
                tags,
            });
        }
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

static PATH_LOCKS: std::sync::OnceLock<
    std::sync::Mutex<
        std::collections::HashMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>,
    >,
> = std::sync::OnceLock::new();

fn normalize_path_for_locking(path: &Path) -> std::path::PathBuf {
    // Normalize the parent, never the destination file: atomic replacement may
    // replace a symlink. Keep the same key before and after creating missing dirs.
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut ancestor = absolute.parent();
    while let Some(parent) = ancestor {
        if let Ok(canonical) = parent.canonicalize()
            && let Ok(tail) = absolute.strip_prefix(parent)
        {
            return canonical.join(tail);
        }
        ancestor = parent.parent();
    }
    absolute
}

fn sidecar_lock_path(path: &Path) -> std::path::PathBuf {
    let mut file_name = OsString::from(".");
    file_name.push(
        path.file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("settings.json")),
    );
    file_name.push(".lock");
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(file_name)
}

fn with_path_lock<R>(path: &Path, op: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let key = normalize_path_for_locking(path);
    let lock = {
        let locks =
            PATH_LOCKS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut map = locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.entry(key.clone())
            .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let parent = key.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "failed to create settings directory {}: {error}",
            parent.display()
        )
    })?;
    let lock_path = sidecar_lock_path(&key);
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            format!(
                "failed to open settings lock {}: {error}",
                lock_path.display()
            )
        })?;
    lock_file.lock().map_err(|error| {
        format!(
            "failed to acquire settings lock {}: {error}",
            lock_path.display()
        )
    })?;
    op()
}

fn atomic_save_settings_locked(path: &Path, settings: &AppSettings) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;

    let content = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("settings.json");
    let prefix = format!(".{file_name}.tmp.");

    let mut temp_file = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(parent)
        .map_err(|e| format!("failed to create temporary settings file: {e}"))?;

    use std::io::Write;
    temp_file
        .write_all(content.as_bytes())
        .map_err(|e| format!("failed to write temporary settings file: {e}"))?;
    temp_file
        .as_file()
        .sync_all()
        .map_err(|e| format!("failed to sync temporary settings file: {e}"))?;

    temp_file.persist(path).map_err(|e| {
        format!(
            "failed to atomically persist settings to {}: {}",
            path.display(),
            e.error
        )
    })?;

    #[cfg(unix)]
    {
        let _ = fs::File::open(parent).and_then(|dir| dir.sync_all());
    }

    Ok(())
}

/// Atomically saves app settings under thread and process exclusion for the target path.
pub fn save_settings(path: &Path, settings: &AppSettings) -> Result<(), String> {
    with_path_lock(path, || atomic_save_settings_locked(path, settings))
}

/// Atomically loads, mutates, and saves app settings under mutual exclusion for the target path.
///
/// Prevents lost updates from concurrent read-modify-write operations across threads and processes.
/// If `mutate` returns an `Err`, or if reading/parsing fails, the settings file is left untouched.
/// If the settings file is corrupted, returns an error without overwriting it with default values.
pub fn update_settings<F, R>(path: &Path, mutate: F) -> Result<R, String>
where
    F: FnOnce(&mut AppSettings) -> Result<R, String>,
{
    with_path_lock(path, || {
        let mut settings = load_settings(path)?;
        let result = mutate(&mut settings)?;
        atomic_save_settings_locked(path, &settings)?;
        Ok(result)
    })
}

/// Adds a loop folder only when it is not already registered by path or canonical path.
/// Returns whether settings changed, leaving the settings file untouched for duplicates.
pub fn add_loop_folder(path: &Path, folder: std::path::PathBuf) -> Result<bool, String> {
    with_path_lock(path, || {
        let mut settings = load_settings(path)?;
        let canonical_folder = folder.canonicalize().ok();
        let already_registered = settings.library.loop_folders.iter().any(|existing| {
            existing == &folder
                || canonical_folder.as_ref().is_some_and(|canonical| {
                    existing
                        .canonicalize()
                        .is_ok_and(|existing_canonical| existing_canonical == *canonical)
                })
        });
        if already_registered {
            return Ok(false);
        }
        settings.library.loop_folders.push(folder);
        atomic_save_settings_locked(path, &settings)?;
        Ok(true)
    })
}

/// Updates only the sections owned by the settings panel, preserving independently
/// edited library folders, plug-in preferences and recent projects from disk.
pub fn update_panel_settings(path: &Path, requested: &AppSettings) -> Result<(), String> {
    validate_audio_settings(&requested.audio)?;
    update_settings(path, |current| {
        current.general = requested.general.clone();
        current.audio = requested.audio.clone();
        current.ai = requested.ai.clone();
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    #[test]
    fn master_output_roundtrips_and_rejects_invalid_channels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.audio.master_output = float_engine::MasterOutputMapping {
            mode: float_engine::MasterOutputMode::Mono,
            first_channel: 4,
        };
        update_panel_settings(&path, &settings).unwrap();
        assert_eq!(
            load_settings(&path).unwrap().audio.master_output,
            settings.audio.master_output
        );
        settings.audio.master_output.first_channel = 0;
        assert!(update_panel_settings(&path, &settings).is_err());
        assert_eq!(
            load_settings(&path)
                .unwrap()
                .audio
                .master_output
                .first_channel,
            4
        );
    }

    #[test]
    fn default_audio_rate_preserves_non_44100_projects_and_explicit_request_wins() {
        let mut settings = AppSettings::default();
        settings.audio.sample_rate = None;
        for project_rate in [44_100, 48_000, 96_000] {
            assert_eq!(
                settings.audio.sample_rate_for_project(project_rate),
                project_rate
            );
        }
        settings.audio.sample_rate = Some(96_000);
        assert_eq!(settings.audio.sample_rate_for_project(48_000), 96_000);
    }

    #[test]
    fn settings_lock_key_is_stable_when_missing_parent_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/nested/settings.json");
        let before = normalize_path_for_locking(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        save_settings(&path, &AppSettings::default()).unwrap();
        assert_eq!(before, normalize_path_for_locking(&path));
    }

    #[test]
    fn settings_updates_are_serialized_across_processes() {
        const TEST_PATH_ENV: &str = "FLOAT_SETTINGS_LOCK_TEST_PATH";
        const WORKER_ENV: &str = "FLOAT_SETTINGS_LOCK_TEST_WORKER";
        const UPDATES_PER_WORKER: usize = 20;
        const WORKERS: usize = 4;

        if let Some(path) = std::env::var_os(TEST_PATH_ENV) {
            let path = std::path::PathBuf::from(path);
            let worker = std::env::var(WORKER_ENV).unwrap();
            for update in 0..UPDATES_PER_WORKER {
                update_settings(&path, |settings| {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    settings.recent_projects.push(RecentProject {
                        path: std::path::PathBuf::from(format!("{worker}-{update}")),
                        name: format!("{worker}-{update}"),
                        last_opened_unix: update as i64,
                    });
                    Ok(())
                })
                .unwrap();
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        save_settings(&path, &AppSettings::default()).unwrap();
        let test_binary = std::env::current_exe().unwrap();
        let mut children: Vec<Child> = (0..WORKERS)
            .map(|worker| {
                Command::new(&test_binary)
                    .arg("--exact")
                    .arg("settings::tests::settings_updates_are_serialized_across_processes")
                    .arg("--nocapture")
                    .env(TEST_PATH_ENV, &path)
                    .env(WORKER_ENV, worker.to_string())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in &mut children {
            assert!(child.wait().unwrap().success());
        }

        let loaded = load_settings(&path).unwrap();
        assert_eq!(
            loaded.recent_projects.len(),
            WORKERS * UPDATES_PER_WORKER,
            "every process update must survive the read-modify-write cycle"
        );
    }

    #[test]
    fn loads_legacy_ai_settings_and_drops_retired_fields_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut legacy = serde_json::to_value(AppSettings::default()).unwrap();
        legacy["ai"]["provider"] = serde_json::json!("gemini");
        legacy["ai"]["model"] = serde_json::json!("gemini-test");
        legacy["ai"]["jev_enabled"] = serde_json::json!(true);
        legacy["ai"]["jev_endpoint"] = serde_json::json!("https://api.typesafe.ai/v1/systemone");
        legacy["ai"]["jev_model"] = serde_json::json!("jev-latest");
        legacy["ai"]["cloud_consent"] = serde_json::json!(false);
        legacy["ai"]["jev_cloud_consent"] = serde_json::json!(false);
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();

        let settings = load_settings(&path).unwrap();
        assert_eq!(
            settings.ai.provider,
            Some(crate::ai_provider::AiProviderKind::Gemini)
        );
        assert_eq!(settings.ai.model.as_deref(), Some("gemini-test"));
        save_settings(&path, &settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(saved["ai"].get("cloud_consent").is_none());
        assert!(saved["ai"].get("jev_cloud_consent").is_none());
        for retired in ["jev_enabled", "jev_endpoint", "jev_model"] {
            assert!(
                saved["ai"].get(retired).is_none(),
                "{retired} must be dropped"
            );
        }
    }

    #[test]
    fn reasoning_level_settings_keep_reading_the_old_boolean_form() {
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old["ai"]["partner_reasoning"] = serde_json::json!(true);
        old["ai"]["partner_effort"] = serde_json::json!("medium");
        let old: AppSettings = serde_json::from_value(old).unwrap();
        assert!(old.ai.partner_reasoning);
        assert_eq!(
            old.ai.partner_effort,
            Some(crate::ai_tools::PartnerEffort::Medium)
        );
        // A boolean with no level means "on at the model's default".
        let mut bare = serde_json::to_value(AppSettings::default()).unwrap();
        bare["ai"]["partner_reasoning"] = serde_json::json!(true);
        bare["ai"].as_object_mut().unwrap().remove("partner_effort");
        let bare: AppSettings = serde_json::from_value(bare).unwrap();
        assert!(bare.ai.partner_reasoning && bare.ai.partner_effort.is_none());
        // Levels added with graded reasoning round-trip.
        let mut graded = serde_json::to_value(AppSettings::default()).unwrap();
        graded["ai"]["partner_reasoning"] = serde_json::json!(true);
        graded["ai"]["partner_effort"] = serde_json::json!("xhigh");
        let graded: AppSettings = serde_json::from_value(graded).unwrap();
        assert_eq!(
            graded.ai.partner_effort,
            Some(crate::ai_tools::PartnerEffort::Xhigh)
        );
        assert_eq!(
            serde_json::to_value(&graded).unwrap()["ai"]["partner_effort"],
            "xhigh"
        );
    }

    #[test]
    fn old_provider_selection_and_multiple_compatible_connections_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut legacy = serde_json::to_value(AppSettings::default()).unwrap();
        let ai = legacy["ai"].as_object_mut().unwrap();
        ai.remove("connections");
        ai.remove("local_endpoints");
        ai.insert("provider".into(), serde_json::json!("ollama"));
        ai.insert(
            "endpoint".into(),
            serde_json::json!("http://127.0.0.1:2222"),
        );
        ai.insert("model".into(), serde_json::json!("music-model"));
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut saved = load_settings(&path).unwrap();
        assert_eq!(saved.ai.endpoint.as_deref(), Some("http://127.0.0.1:2222"));
        assert_eq!(saved.ai.model.as_deref(), Some("music-model"));
        assert!(saved.ai.connections.is_empty());
        use crate::ai_provider::{AiProviderKind, CompatibleConnection};
        for (anthropic, name) in [(false, "Home"), (true, "Studio")] {
            let connection = CompatibleConnection {
                id: uuid::Uuid::new_v4(),
                endpoint: format!("https://{}.example/v1", name.to_lowercase()),
            };
            let provider = if anthropic {
                AiProviderKind::AnthropicCompatible(connection)
            } else {
                AiProviderKind::OpenAiCompatible(connection)
            };
            saved.ai.connections.push(NamedAiConnection {
                name: name.into(),
                provider,
            });
        }
        save_settings(&path, &saved).unwrap();
        assert_eq!(load_settings(&path).unwrap().ai, saved.ai);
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

    #[cfg(unix)]
    #[test]
    fn loop_library_walker_skips_external_symlinks_cycles_and_duplicate_roots() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("approved");
        let nested = root.join("nested");
        let outside = directory.path().join("outside");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let inside_wav = nested.join("inside.wav");
        std::fs::write(&inside_wav, b"metadata-only fixture").unwrap();
        std::fs::write(outside.join("outside.wav"), b"metadata-only fixture").unwrap();
        symlink(&root, nested.join("cycle")).unwrap();
        symlink(&outside, root.join("outside-alias")).unwrap();

        let mut settings = AppSettings::default();
        settings
            .library
            .loop_folders
            .extend([root.clone(), nested.clone()]);

        let entries = index_loop_library(&settings);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, inside_wav.to_string_lossy());
    }

    #[test]
    fn nested_loop_root_gets_its_own_depth_budget_without_duplicate_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("approved");
        let mut nested_root = root.clone();
        for depth in 1..=8 {
            nested_root = nested_root.join(format!("level-{depth}"));
        }
        let deeper = nested_root.join("depth-nine");
        std::fs::create_dir_all(&deeper).unwrap();
        let at_limit = nested_root.join("at-limit.wav");
        let beyond_parent_limit = deeper.join("beyond-parent-limit.wav");
        std::fs::write(&at_limit, b"metadata-only fixture").unwrap();
        std::fs::write(&beyond_parent_limit, b"metadata-only fixture").unwrap();

        let mut settings = AppSettings::default();
        settings
            .library
            .loop_folders
            .extend([root, nested_root.clone()]);

        let entries = index_loop_library(&settings);
        let paths = entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<std::collections::HashSet<_>>();

        assert_eq!(
            entries.len(),
            2,
            "re-walking a nested root must not duplicate files"
        );
        assert!(paths.contains(at_limit.to_str().unwrap()));
        assert!(paths.contains(beyond_parent_limit.to_str().unwrap()));
    }

    #[test]
    fn add_loop_folder_duplicate_does_not_rewrite_settings() {
        let directory = tempfile::tempdir().unwrap();
        let settings_path = directory.path().join("settings.json");
        let library = directory.path().join("loops");
        std::fs::create_dir(&library).unwrap();
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(library.clone());
        save_settings(&settings_path, &settings).unwrap();
        let original_bytes = std::fs::read(&settings_path).unwrap();
        let original_modified = std::fs::metadata(&settings_path)
            .unwrap()
            .modified()
            .unwrap();

        assert!(!add_loop_folder(&settings_path, library.clone()).unwrap());
        assert_eq!(std::fs::read(&settings_path).unwrap(), original_bytes);
        assert_eq!(
            std::fs::metadata(&settings_path)
                .unwrap()
                .modified()
                .unwrap(),
            original_modified
        );
    }

    #[cfg(unix)]
    #[test]
    fn add_loop_folder_treats_canonical_alias_as_duplicate() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let settings_path = directory.path().join("settings.json");
        let library = directory.path().join("loops");
        let alias = directory.path().join("loops-alias");
        std::fs::create_dir(&library).unwrap();
        symlink(&library, &alias).unwrap();
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(library.clone());
        save_settings(&settings_path, &settings).unwrap();
        let original_bytes = std::fs::read(&settings_path).unwrap();

        assert!(!add_loop_folder(&settings_path, alias).unwrap());
        assert_eq!(std::fs::read(&settings_path).unwrap(), original_bytes);
        assert_eq!(
            load_settings(&settings_path).unwrap().library.loop_folders,
            [library]
        );
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let mut settings = AppSettings::default();
        settings.general.language = "ja".to_owned();
        settings.general.terminology_mode = TerminologyMode::Technical;
        settings.general.theme = ThemePreference::Dark;
        settings.general.default_instrument = Some("float.synth".to_owned());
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
    fn default_instrument_roundtrips_and_null_means_none() {
        // 既定の設定をJSON化し、操作レベルと既定の楽器だけを差し替えて読み込む。
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value["general"]["terminology_mode"] = serde_json::json!("technical");
        value["general"]["default_instrument"] = serde_json::json!("float.piano");
        let settings: AppSettings = serde_json::from_value(value).unwrap();
        assert_eq!(
            settings.general.terminology_mode,
            TerminologyMode::Technical
        );
        assert_eq!(
            settings.general.default_instrument.as_deref(),
            Some("float.piano")
        );
        let again: AppSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            again.general.default_instrument.as_deref(),
            Some("float.piano")
        );

        // 明示的な null と、キー自体が無い旧ファイルはどちらも「なし」。
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        value["general"]["default_instrument"] = serde_json::Value::Null;
        let explicit: AppSettings = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(explicit.general.default_instrument, None);
        value["general"]
            .as_object_mut()
            .unwrap()
            .remove("default_instrument");
        let legacy: AppSettings = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.general.default_instrument, None);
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
        assert_eq!(settings.general.theme, ThemePreference::System);
        // 旧設定ファイルには「既定の楽器」が無い。未設定＝なし（空のMIDIトラック）。
        assert_eq!(settings.general.default_instrument, None);
        assert_eq!(
            settings.audio.master_output,
            float_engine::MasterOutputMapping::default()
        );
        assert!(settings.library.loop_folders.is_empty());
        assert_eq!(settings.ai, AiSettings::default());
    }

    #[test]
    fn update_settings_creates_file_if_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert!(!path.exists());

        update_settings(&path, |settings| {
            settings.general.language = "ja".to_owned();
            Ok(())
        })
        .unwrap();

        assert!(path.exists());
        let loaded = load_settings(&path).unwrap();
        assert_eq!(loaded.general.language, "ja");
    }

    #[test]
    fn update_settings_preserves_original_when_closure_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let mut initial = AppSettings::default();
        initial.general.language = "ja".to_owned();
        save_settings(&path, &initial).unwrap();

        let result: Result<(), String> = update_settings(&path, |settings| {
            settings.general.language = "fr".to_owned();
            Err("abort mutation".to_string())
        });
        assert!(result.is_err());

        let loaded = load_settings(&path).unwrap();
        assert_eq!(loaded.general.language, "ja");
    }

    #[test]
    fn update_settings_never_overwrites_corrupt_file_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let corrupt_payload = "{\ninvalid json data\n";
        std::fs::write(&path, corrupt_payload).unwrap();

        let result: Result<(), String> = update_settings(&path, |settings| {
            settings.general.language = "fr".to_owned();
            Ok(())
        });
        assert!(result.is_err());

        // The corrupt content must NOT be overwritten with defaults.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert_eq!(raw, corrupt_payload);
    }
}
