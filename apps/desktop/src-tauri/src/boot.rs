//! Shell-independent desktop runtime construction.
//!
//! Both the Tauri window shell and the headless automation entry point build the same
//! [`DesktopRuntime`] (engine service, audio host, Tool API, bridge, resident MCP HTTP).
//! What differs is how startup questions are answered — native dialogs versus a fixed
//! policy — and where events go. Those are injected through [`StartupPrompter`] and
//! [`EventSink`], so this module never touches Tauri.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use float_tools::{
    BridgeServer, DraftStore, HttpAuthRegistry, ProjectOpenPlan, ToolApi,
    open_project_service_with_plugin_exclusions, plan_project_open,
};

use crate::facade::{BackendStatusView, DesktopFacade};
use crate::runtime::{AudioHost, AudioMode, ResidentHttpServer};
use crate::session::DesktopRuntime;

/// What to do when the previous session did not close cleanly and a newer autosave exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UncleanShutdownPolicy {
    /// Ignore the autosave and load the last committed generation.
    #[default]
    Discard,
    /// Commit the newest valid autosave before loading.
    Recover,
}

/// What to do when the current generation is rejected but a validated backup exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BackupPolicy {
    /// Fail startup instead of silently opening older data.
    #[default]
    Abort,
    /// Open the validated backup.
    Accept,
}

/// Answer to an autosave recovery proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryChoice {
    /// Commit the autosave and continue.
    Restore,
    /// Ignore the autosave and load the committed generation.
    Discard,
    /// Abort startup.
    Abort,
}

/// Answers the questions startup would otherwise ask through native dialogs.
pub trait StartupPrompter {
    /// How to treat the offered autosave. `message` is the human-readable proposal.
    fn confirm_autosave_recovery(&self, message: &str) -> RecoveryChoice;
    /// Whether to open the validated backup described by `notice`.
    fn confirm_backup(&self, notice: &str) -> bool;
    /// Reports that the project cannot be loaded at all (recovery editing is a later phase).
    fn report_recovery_required(&self, notice: &str);
}

/// Dialog-free prompter driven entirely by launch flags.
#[derive(Clone, Copy, Debug, Default)]
pub struct NonInteractivePrompter {
    /// Policy for unclean-shutdown autosave proposals.
    pub on_unclean: UncleanShutdownPolicy,
    /// Policy for validated-backup proposals.
    pub on_backup: BackupPolicy,
}

impl StartupPrompter for NonInteractivePrompter {
    fn confirm_autosave_recovery(&self, message: &str) -> RecoveryChoice {
        eprintln!(
            "float-desktop: autosave recovery available ({:?}):\n{message}",
            self.on_unclean
        );
        match self.on_unclean {
            UncleanShutdownPolicy::Recover => RecoveryChoice::Restore,
            UncleanShutdownPolicy::Discard => RecoveryChoice::Discard,
        }
    }

    fn confirm_backup(&self, notice: &str) -> bool {
        eprintln!(
            "float-desktop: backup available ({:?}):\n{notice}",
            self.on_backup
        );
        self.on_backup == BackupPolicy::Accept
    }

    fn report_recovery_required(&self, notice: &str) {
        eprintln!("float-desktop: {notice}");
    }
}

/// Everything needed to construct a runtime for one project.
#[derive(Clone, Debug)]
pub struct BootOptions {
    /// Project to open or create: a `.floatproj` directory, or a single-file `.floatproj`
    /// container that is edited through a working directory under `work_root`.
    pub project_dir: PathBuf,
    /// Create a fresh project, skipping recovery and load planning.
    pub force_new: bool,
    /// Application version recorded in saved projects.
    pub app_version: String,
    /// Directory holding `settings.json`.
    pub config_dir: PathBuf,
    /// Directory holding working copies of single-file project containers.
    pub work_root: PathBuf,
    /// Real device output or a real-time-paced null backend.
    pub audio: AudioMode,
    /// App-level plug-in catalog to share with the runtime. The desktop app
    /// manages one before any project opens, so Settings can list and scan
    /// plug-ins from the startup screen; `None` creates a private catalog.
    pub plugin_catalog: Option<crate::plugin_catalog::PluginCatalogManager>,
}

/// Result of a successful boot: the runtime plus a facade clone for pumps and servers.
pub struct BootedRuntime {
    /// Managed runtime (audio host, bridge, HTTP MCP, session guard).
    pub runtime: DesktopRuntime,
    /// Facade shared with the runtime.
    pub facade: DesktopFacade,
    /// Draft store shared between UI and MCP tool APIs.
    pub drafts: DraftStore,
}

/// Builds the desktop runtime without any UI dependency.
///
/// Mirrors the historical Tauri startup sequence exactly: session guard → recovery proposal →
/// load plan → engine service → audio host → tool APIs → resident HTTP → facade → bridge.
pub fn boot_runtime<P: StartupPrompter>(
    options: &BootOptions,
    prompter: &P,
) -> Result<BootedRuntime, Box<dyn std::error::Error>> {
    boot_with_bridge_policy(options, prompter, false)
}

pub(crate) fn boot_with_bridge_policy<P: StartupPrompter>(
    options: &BootOptions,
    prompter: &P,
    allow_denied_bridge: bool,
) -> Result<BootedRuntime, Box<dyn std::error::Error>> {
    // Reject configuration before resolving/extracting a project or acquiring its lease.
    let engine = crate::engine_policy::resolve_engine(
        std::env::var_os("FLOAT_MUSIC_MAKING_ENGINE").as_deref(),
    )
    .map_err(|error| {
        release_reserved_container(&options.project_dir, options.force_new);
        std::io::Error::other(error)
    })?;
    boot_runtime_with_resolved_engine(options, prompter, engine, allow_denied_bridge)
}

// Unsupported plug-in fixtures must select Legacy locally, never by mutating
// process-global environment while the default-Music suite runs concurrently.
#[cfg(test)]
pub(crate) fn boot_legacy_fixture<P: StartupPrompter>(
    options: &BootOptions,
    prompter: &P,
) -> Result<BootedRuntime, Box<dyn std::error::Error>> {
    boot_runtime_with_resolved_engine(
        options,
        prompter,
        crate::engine_policy::ApplicationEngine::DiagnosticLegacy,
        false,
    )
}

fn boot_runtime_with_resolved_engine<P: StartupPrompter>(
    options: &BootOptions,
    prompter: &P,
    engine: crate::engine_policy::ApplicationEngine,
    allow_denied_bridge: bool,
) -> Result<BootedRuntime, Box<dyn std::error::Error>> {
    let music_making = engine == crate::engine_policy::ApplicationEngine::Music;
    let settings = crate::settings::load_settings(&options.config_dir.join("settings.json"))
        .map_err(|error| {
            release_reserved_container(&options.project_dir, options.force_new);
            std::io::Error::other(format!("Invalid application settings: {error}"))
        })?;
    if !music_making {
        eprintln!(
            "float-desktop: diagnostic Legacy explicitly selected by FLOAT_MUSIC_MAKING_ENGINE=0; this is not Music migration qualification"
        );
    }
    let force_new = options.force_new;
    let location =
        match resolve_project_location(&options.project_dir, force_new, &options.work_root) {
            Ok(location) => location,
            Err(error) => {
                release_reserved_container(&options.project_dir, force_new);
                return Err(error.into());
            }
        };
    let project_dir = &location.work_dir;
    let catalog = options.plugin_catalog.clone().unwrap_or_default();
    let should_scan_catalog = options.plugin_catalog.is_some();

    // v3 §8 Phase 1: unclean shutdown detection + autosave recovery proposal.
    let (session_guard, session_state) =
        float_persist::SessionGuard::acquire(project_dir, now_unix_seconds())?;
    let mut session_guard = Some(session_guard);

    let ready = (|| -> Result<_, Box<dyn std::error::Error>> {
        if !force_new && session_state == float_persist::SessionState::PreviousUnclean {
            propose_autosave_recovery(prompter, project_dir)?;
        }

        let (plan, load_notice) = if force_new {
            (ProjectOpenPlan::CreateNew, None)
        } else {
            approve_load_plan(prompter, project_dir)?
        };
        let sweep_current = matches!(&plan, ProjectOpenPlan::LoadCurrent(_));
        // Restore and scan before the engine inspects saved plug-in states. GUI
        // startup may already have completed its scan while the hub was open;
        // opening a project must not start the same discovery pass again.
        let _ = catalog.restore_cache(&options.config_dir, &settings.plugins.disabled);
        if music_making && !should_scan_catalog {
            catalog.seed_builtin_only(&settings.plugins.disabled);
        }
        if should_scan_catalog {
            crate::loop_search::start_background_indexer(options.config_dir.clone());
            if catalog.snapshot().status.scan_id == 0 {
                let _ = catalog.start_scan(&settings.plugins);
            }
        }
        let (service, rt, decision) = if music_making {
            float_tools::open_music_making_project_service_with_plugin_exclusions(
                project_dir,
                &options.app_version,
                plan,
                settings.plugins.disabled.clone(),
            )
            .map_err(|error| std::io::Error::other(format!(
                "Music engine could not open this project: {error}. No Legacy fallback was attempted; project processors and automation were not removed."
            )))?
        } else {
            open_project_service_with_plugin_exclusions(
                project_dir,
                &options.app_version,
                plan,
                settings.plugins.disabled.clone(),
            )?
        };
        service
            .set_export_manifest_dir(options.config_dir.join("exports"))
            .map_err(std::io::Error::other)?;
        // Admission must succeed before maintenance can modify project storage.
        if sweep_current {
            let _ = session_guard
                .as_ref()
                .expect("startup owns session lease")
                .run_startup_gc(float_persist::DEFAULT_GC_GRACE_SECONDS, now_unix_seconds());
        }
        if force_new && let Some(container) = &location.container {
            // A new single-file project exists only once its first commit is packed.
            float_persist::container::pack_container(project_dir, container)?;
        }
        let opened_revision = service.snapshot()?.revision().get();
        let initial_saved_revision = match decision {
            float_tools::ProjectOpenDecision::Created
            | float_tools::ProjectOpenDecision::LoadedCurrent => Some(opened_revision),
            float_tools::ProjectOpenDecision::LoadedBackup
            | float_tools::ProjectOpenDecision::LoadedCurrentInitialized => None,
        };

        let project_sr = service.snapshot()?.project().meta().sample_rate();
        let sample_rate = settings.audio.sample_rate_for_project(project_sr);
        let buffer_size = settings.audio.buffer_size.unwrap_or(256);
        let device_id = settings.audio.output_device.clone();

        // Apply metronome volume default on startup
        service
            .transport()
            .set_metronome_volume(settings.audio.metronome_volume);

        let backend = Arc::new(Mutex::new(BackendStatusView {
            state: "starting".to_owned(),
            detail: "Opening default audio output".to_owned(),
            events: Vec::new(),
            sr_mode: Default::default(),
            actual_sample_rate: None,
            actual_buffer_size: None,
        }));
        let audio = AudioHost::start(
            rt,
            options.audio,
            (device_id, settings.audio.master_output),
            sample_rate,
            buffer_size,
            Arc::clone(&backend),
            Arc::clone(&service),
        );
        let drafts = DraftStore::default();
        let tool_api = Arc::new(configure_ml(
            ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "desktop-ui",
                float_core::PermissionLevel::ExecuteSafe,
                Some(float_tools::ProjectPersistence::new(
                    project_dir,
                    &options.app_version,
                )),
                drafts.clone(),
            )
            .with_action_source(float_core::ActionSource::Ai),
        ));
        let http_tool_api = Arc::new(configure_ml(
            ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "desktop-http",
                float_core::PermissionLevel::ExecuteSafe,
                Some(float_tools::ProjectPersistence::new(
                    project_dir,
                    &options.app_version,
                )),
                drafts.clone(),
            )
            .with_action_source(float_core::ActionSource::Mcp),
        ));

        let http_auth = HttpAuthRegistry::default();
        let http = ResidentHttpServer::start(http_tool_api, http_auth.clone())?;
        let facade = DesktopFacade::new(
            Arc::clone(&service),
            tool_api,
            project_dir.clone(),
            options.app_version.clone(),
            load_notice,
            initial_saved_revision,
            backend,
        )
        .with_container(location.container.clone())
        .with_recording_settings_path(options.config_dir.join("settings.json"))
        .with_sound_library(options.config_dir.clone(), catalog.clone());
        let adapter = Arc::new(crate::agent_adapter::DesktopAgentAdapter::new(
            facade.clone(),
            catalog.clone(),
            options.config_dir.clone(),
        ));
        let adapter_trait: Arc<dyn float_tools::SharedAgentAdapter> = adapter.clone();
        drafts.install_agent_adapter(&adapter_trait);
        let bridge = match BridgeServer::start(
            project_dir.clone(),
            Arc::clone(&service),
            drafts.clone(),
            Some(float_tools::ProjectPersistence::new(
                project_dir,
                &options.app_version,
            )),
        ) {
            Ok(server) => Some(server),
            // The resident MCP bridge is separate from headless Automation RPC.
            Err(float_tools::BridgeError::Io {
                operation: "bind Unix bridge socket",
                source,
                ..
            }) if cfg!(unix)
                && allow_denied_bridge
                && source.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                eprintln!("float-desktop: Unix socket denied; resident MCP bridge unavailable");
                None
            }
            Err(error) => return Err(error.into()),
        };
        Ok(BootedRuntime {
            runtime: DesktopRuntime {
                acp: crate::acp::AcpHost::default(),
                audio: Mutex::new(Some(audio)),
                bridge: Mutex::new(bridge),
                http: Mutex::new(Some(http)),
                facade: facade.clone(),
                session: Mutex::new(session_guard.take()),
                http_auth,
                _service: service,
                shutdown_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                background_threads: Mutex::new(Vec::new()),
                shutdown_lock: Mutex::new(()),
                mirror_sink: Mutex::new(None),
                catalog,
                drafts: drafts.clone(),
                agent_adapter: adapter,
            },
            facade,
            drafts,
        })
    })();

    match ready {
        Ok(ready) => Ok(ready),
        Err(error) => {
            if let Some(session_guard) = session_guard.take() {
                let _ = session_guard.close();
            }
            if let Some(container) = &location.container {
                release_reserved_container(container, force_new);
            }
            Err(error)
        }
    }
}

/// Where a runtime edits a project and, for single-file projects, where saves are packed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectLocation {
    /// Directory-form project the runtime opens, saves and locks.
    pub work_dir: PathBuf,
    /// Single-file `.floatproj` that explicit saves repack, if the project is one.
    pub container: Option<PathBuf>,
}

/// Maps the selected project path onto the directory the runtime edits.
///
/// A regular file is a single-file container: an existing one is opened into its working
/// copy, and with `force_new` (the file is only a reserved, empty placeholder) a fresh
/// working directory is prepared. Any other path is a directory-form project as before.
pub fn resolve_project_location(
    path: &Path,
    force_new: bool,
    work_root: &Path,
) -> Result<ProjectLocation, float_persist::container::ContainerError> {
    if !path.is_file() {
        return Ok(ProjectLocation {
            work_dir: path.to_path_buf(),
            container: None,
        });
    }
    let work_dir = if force_new {
        float_persist::container::create_container_work_dir(path, work_root)?
    } else {
        float_persist::container::open_container(path, work_root)?.work_dir
    };
    Ok(ProjectLocation {
        work_dir,
        container: Some(path.to_path_buf()),
    })
}

/// Releases the name reserved for a new single-file project that was never packed.
fn release_reserved_container(path: &Path, force_new: bool) {
    if force_new
        && std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Attaches the optional ML worker (embedding, parameter model) from environment variables.
fn configure_ml(mut tool_api: ToolApi) -> ToolApi {
    if let (Ok(worker), Ok(model)) = (
        std::env::var("FLOAT_ML_WORKER"),
        std::env::var("FLOAT_EMBEDDING_MODEL"),
    ) {
        tool_api = tool_api.with_embedding_worker(
            float_ml::MlWorkerSupervisor::new(float_ml::SupervisorConfig::new(&worker)),
            float_ml::EmbeddingModelSpec {
                model_id: "desktop-embedding".to_owned(),
                model_version: "env".to_owned(),
                model_path: model.into(),
            },
        );
        if let Ok(param_model) = std::env::var("FLOAT_PARAM_MODEL") {
            tool_api = tool_api.with_param_model(float_ml::ParamModelSpec {
                model_id: "mix-restore".to_owned(),
                model_version: "2".to_owned(),
                model_path: param_model.into(),
            });
        }
    }
    tool_api
}

/// Current UNIX time in seconds, saturating.
pub fn now_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// v3 §8: offers the newest valid autosave after an unclean shutdown. Accepting it
/// commits the autosave as the new current generation through the full save
/// transaction before the normal load plan runs.
fn propose_autosave_recovery<P: StartupPrompter>(
    prompter: &P,
    project_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(candidate) = float_persist::latest_valid_autosave(project_dir) else {
        return Ok(());
    };
    let load_outcome = float_persist::load_project(project_dir);
    let current_is_valid = matches!(
        load_outcome.decision(),
        float_persist::LoadDecision::UseCurrent
    );
    let current_manifest_hash = if current_is_valid {
        float_persist::current_manifest_fingerprint(project_dir)?
    } else {
        None
    };
    let committed = load_outcome.into_loaded();
    let committed_revision = committed.as_ref().map(|loaded| loaded.revision().get());
    let equal_revision_recovery = current_is_valid
        && committed.as_ref().is_some_and(|loaded| {
            candidate.revision == loaded.revision()
                && candidate.loaded.project().meta().project_id()
                    == loaded.project().meta().project_id()
                && candidate.loaded.project() != loaded.project()
                && candidate.base_manifest_hash.as_deref() == current_manifest_hash.as_deref()
                && candidate.base_manifest_hash.is_some()
        });
    if committed_revision.is_some_and(|revision| candidate.revision.get() < revision)
        || (committed_revision == Some(candidate.revision.get()) && !equal_revision_recovery)
    {
        return Ok(());
    }
    let unreflected = float_persist::read_history_log(project_dir)
        .records
        .into_iter()
        .filter(|record| Some(record.revision) > committed_revision)
        .map(|record| format!("- {}", record.label))
        .collect::<Vec<_>>()
        .join("\n");
    let message = if equal_revision_recovery {
        format!(
            "The previous session did not close cleanly.\n\nAn autosave with the same arrangement revision ({}) contains different project state, including possible plug-in state captured for recovery. Restoring it does not advance the arrangement revision.\n\nRestore the recovery state?",
            candidate.revision.get(),
        )
    } else {
        format!(
            "The previous session did not close cleanly.\n\nAn autosave with newer, unsaved work was found (revision {} vs saved {}).\nUnsaved operations:\n{}\n\nRestore the autosave?",
            candidate.revision.get(),
            committed_revision.unwrap_or(0),
            if unreflected.is_empty() {
                "(unknown)".to_owned()
            } else {
                unreflected
            },
        )
    };
    match prompter.confirm_autosave_recovery(&message) {
        RecoveryChoice::Restore => {}
        RecoveryChoice::Discard => return Ok(()),
        RecoveryChoice::Abort => return Err("autosave recovery was declined".into()),
    }
    float_persist::save_project(
        project_dir,
        candidate.loaded.project(),
        candidate.revision,
        candidate.loaded.app_version(),
    )?;
    Ok(())
}

fn approve_load_plan<P: StartupPrompter>(
    prompter: &P,
    project_dir: &Path,
) -> Result<(ProjectOpenPlan, Option<String>), Box<dyn std::error::Error>> {
    let plan = plan_project_open(project_dir);
    match &plan {
        ProjectOpenPlan::LoadBackup { reason, .. } => {
            let notice = format!(
                "Current project state was rejected:\n{reason:?}\n\nOpen the validated backup?"
            );
            if !prompter.confirm_backup(&notice) {
                return Err("backup project selection was declined".into());
            }
            Ok((plan, Some(notice)))
        }
        ProjectOpenPlan::EnterRecovery { reason } => {
            let notice = format!(
                "Float DAW cannot safely load this project:\n{reason:?}\n\nRecovery editing is a Phase 1 task."
            );
            prompter.report_recovery_required(&notice);
            Err(notice.into())
        }
        _ => Ok((plan, None)),
    }
}

#[cfg(test)]
mod recovery_tests {
    use std::sync::Mutex;

    use float_core::{
        MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, TempoMap, TimeSignature,
        Track, TrackId, TrackKind,
    };

    use super::{RecoveryChoice, StartupPrompter, propose_autosave_recovery};

    struct PromptRecorder {
        choice: RecoveryChoice,
        messages: Mutex<Vec<String>>,
    }

    impl PromptRecorder {
        fn restoring() -> Self {
            Self {
                choice: RecoveryChoice::Restore,
                messages: Mutex::new(Vec::new()),
            }
        }

        fn messages(&self) -> Vec<String> {
            self.messages.lock().unwrap().clone()
        }
    }

    impl StartupPrompter for PromptRecorder {
        fn confirm_autosave_recovery(&self, message: &str) -> RecoveryChoice {
            self.messages.lock().unwrap().push(message.to_owned());
            self.choice
        }

        fn confirm_backup(&self, _notice: &str) -> bool {
            false
        }

        fn report_recovery_required(&self, _notice: &str) {}
    }

    fn project(project_id: u128, with_track: bool) -> Project {
        let sample_rate = 48_000;
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(project_id)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let tracks = if with_track {
            vec![Track::new(
                TrackId::from_uuid(uuid::Uuid::from_u128(project_id + 10_000)),
                TrackKind::Audio,
                "Recovery difference",
            )]
        } else {
            Vec::new()
        };
        Project::new(meta, tracks, MixerState::default(), Vec::new()).unwrap()
    }

    fn prepare(dir: &std::path::Path, current: &Project, candidate: &Project, rev: u64) {
        float_persist::save_project(dir, current, ProjectRevision::new(rev), "test").unwrap();
        let base = float_persist::current_manifest_fingerprint(dir)
            .unwrap()
            .expect("saved project has a current manifest");
        float_persist::write_autosave_with_base_manifest(
            dir,
            candidate,
            ProjectRevision::new(rev),
            "test",
            1,
            10,
            Some(base),
        )
        .unwrap();
    }

    #[test]
    fn same_revision_matching_project_with_different_state_can_be_restored_without_revision_claim()
    {
        let dir = tempfile::tempdir().unwrap();
        let current = project(71, false);
        let candidate = project(71, true);
        prepare(dir.path(), &current, &candidate, 5);
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        let messages = prompter.messages();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("same arrangement revision"));
        assert!(messages[0].contains("does not advance the arrangement revision"));
        let recovered = float_persist::load_project(dir.path());
        assert_eq!(recovered.loaded().unwrap().revision().get(), 5);
        assert_eq!(
            recovered.loaded().unwrap().project().meta().project_id(),
            candidate.meta().project_id()
        );
        assert_eq!(recovered.loaded().unwrap().project().tracks().len(), 1);
    }

    #[test]
    fn same_revision_identical_state_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(72, false);
        prepare(dir.path(), &current, &current, 5);
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
    }

    #[test]
    fn same_revision_autosave_from_another_project_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(73, false);
        let candidate = project(74, true);
        prepare(dir.path(), &current, &candidate, 5);
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
        let loaded = float_persist::load_project(dir.path());
        assert_eq!(
            loaded.loaded().unwrap().project().meta().project_id(),
            current.meta().project_id()
        );
        assert!(loaded.loaded().unwrap().project().tracks().is_empty());
    }

    #[test]
    fn lower_revision_autosave_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(75, false);
        let candidate = project(75, true);
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(6), "test").unwrap();
        float_persist::write_autosave(
            dir.path(),
            &candidate,
            ProjectRevision::new(5),
            "test",
            1,
            10,
        )
        .unwrap();
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
    }

    #[test]
    fn equal_revision_recovery_does_not_bypass_invalid_current_manifest_policy() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(76, false);
        let candidate = project(76, true);
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(5), "test").unwrap();
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(5), "test").unwrap();
        float_persist::write_autosave(
            dir.path(),
            &candidate,
            ProjectRevision::new(5),
            "test",
            1,
            10,
        )
        .unwrap();
        std::fs::write(dir.path().join("manifests/current.json"), b"invalid").unwrap();
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
    }

    #[test]
    fn equal_revision_autosave_is_rejected_after_manifest_changes() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(77, false);
        let candidate = project(77, true);
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(5), "test").unwrap();
        let old_base = float_persist::current_manifest_fingerprint(dir.path())
            .unwrap()
            .unwrap();
        float_persist::write_autosave_with_base_manifest(
            dir.path(),
            &candidate,
            ProjectRevision::new(5),
            "test",
            1,
            10,
            Some(old_base),
        )
        .unwrap();
        // A same-revision manual save can change the manifest while retaining the revision.
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(5), "test-v2")
            .unwrap();
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
    }

    #[test]
    fn equal_revision_legacy_autosave_without_lineage_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let current = project(78, false);
        let candidate = project(78, true);
        float_persist::save_project(dir.path(), &current, ProjectRevision::new(5), "test").unwrap();
        float_persist::write_autosave(
            dir.path(),
            &candidate,
            ProjectRevision::new(5),
            "test",
            1,
            10,
        )
        .unwrap();
        let prompter = PromptRecorder::restoring();

        propose_autosave_recovery(&prompter, dir.path()).unwrap();

        assert!(prompter.messages().is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headless_boot_restores_catalog_before_background_sound_learning() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir(&config).unwrap();
        let id = "vst3:00112233445566778899AABBCCDDEEFF";
        std::fs::write(
            config.join("plugin-catalog.json"),
            serde_json::to_vec(&vec![crate::plugin_catalog::PluginCatalogEntry {
                id: id.into(),
                name: "Cached instrument".into(),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
                role: float_plugin::PluginCapability::Instrument,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            }])
            .unwrap(),
        )
        .unwrap();
        let booted = crate::boot::boot_legacy_fixture(
            &BootOptions {
                project_dir: directory.path().join("catalog-boot"),
                force_new: true,
                app_version: "test".into(),
                config_dir: config,
                work_root: directory.path().join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        // No catalog/Agent request has run: saved-state learning must already
        // have the installed identities it needs to select instrument states.
        assert!(
            booted
                .runtime
                .catalog
                .snapshot()
                .plugins
                .iter()
                .any(|p| p.id == id)
        );
        booted.runtime.shutdown().unwrap();
    }
}
