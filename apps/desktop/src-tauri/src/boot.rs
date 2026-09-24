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
    DraftStore, HttpAuthRegistry, ProjectOpenPlan, ToolApi,
    open_project_service_with_plugin_exclusions, plan_project_open,
};

use crate::facade::{BackendStatusView, DesktopFacade};
use crate::runtime::{AudioHost, AudioMode, ResidentHttpServer};
use crate::{BridgeServer, DesktopRuntime};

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
    /// `.floatproj` directory to open or create.
    pub project_dir: PathBuf,
    /// Create a fresh project, skipping recovery and load planning.
    pub force_new: bool,
    /// Application version recorded in saved projects.
    pub app_version: String,
    /// Directory holding `settings.json`.
    pub config_dir: PathBuf,
    /// Real device output or a real-time-paced null backend.
    pub audio: AudioMode,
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
    let project_dir = &options.project_dir;
    let force_new = options.force_new;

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
        let settings_path = options.config_dir.join("settings.json");
        let settings = crate::settings::load_settings(&settings_path)
            .unwrap_or_else(|_| crate::settings::AppSettings::default());
        let (service, rt, decision) = open_project_service_with_plugin_exclusions(
            project_dir,
            &options.app_version,
            plan,
            settings.plugins.disabled.clone(),
        )?;
        let opened_revision = service.snapshot()?.revision().get();
        let initial_saved_revision = match decision {
            float_tools::ProjectOpenDecision::Created
            | float_tools::ProjectOpenDecision::LoadedCurrent => Some(opened_revision),
            float_tools::ProjectOpenDecision::LoadedBackup => None,
        };

        let project_sr = service.snapshot()?.project().meta().sample_rate();
        let sample_rate = settings.audio.sample_rate.unwrap_or(project_sr);
        let buffer_size = settings.audio.buffer_size.unwrap_or(256);
        let device_id = settings.audio.output_device.clone();

        // Apply the saved metronome volume on startup; an out-of-range value from a
        // hand-edited settings file keeps the engine default instead of reaching the RT mix.
        if crate::facade::is_valid_metronome_volume(settings.audio.metronome_volume) {
            service
                .transport()
                .set_metronome_volume(settings.audio.metronome_volume);
        }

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
            device_id,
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
                None,
                drafts.clone(),
            )
            .with_action_source(float_core::ActionSource::Ai),
        ));
        let http_tool_api = Arc::new(configure_ml(
            ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "desktop-http",
                float_core::PermissionLevel::ProposeOnly,
                None,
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
        );
        let bridge = BridgeServer::start(project_dir, Arc::clone(&service), drafts.clone(), None)?;
        Ok(BootedRuntime {
            runtime: DesktopRuntime {
                audio: Mutex::new(Some(audio)),
                bridge: Mutex::new(Some(bridge)),
                http: Mutex::new(Some(http)),
                facade: facade.clone(),
                session: Mutex::new(session_guard.take()),
                http_auth,
                _service: service,
                mirror_sink: Mutex::new(None),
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
            Err(error)
        }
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
                model_id: "audio-to-parameters".to_owned(),
                model_version: "env".to_owned(),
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
    let committed_revision = float_persist::load_project(project_dir)
        .loaded()
        .map(|loaded| loaded.revision().get());
    if committed_revision.is_some_and(|revision| candidate.revision.get() <= revision) {
        return Ok(());
    }
    let unreflected = float_persist::read_history_log(project_dir)
        .records
        .into_iter()
        .filter(|record| Some(record.revision) > committed_revision)
        .map(|record| format!("- {}", record.label))
        .collect::<Vec<_>>()
        .join("\n");
    let message = format!(
        "The previous session did not close cleanly.\n\nAn autosave with newer, unsaved work was found (revision {} vs saved {}).\nUnsaved operations:\n{}\n\nRestore the autosave?",
        candidate.revision.get(),
        committed_revision.unwrap_or(0),
        if unreflected.is_empty() {
            "(unknown)".to_owned()
        } else {
            unreflected
        },
    );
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
