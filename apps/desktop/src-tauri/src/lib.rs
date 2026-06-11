#![deny(missing_docs)]
#![forbid(unsafe_code)]

//! Tauri single-webview shell for Float DAW Phase 0.

mod commands;
mod facade;
mod runtime;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use float_engine::EngineServiceThread;
use float_tools::{
    BridgeServer, DraftStore, ProjectOpenPlan, ToolApi, open_project_service_from_plan,
    plan_project_open,
};
use serde::Serialize;
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

pub use facade::{
    BackendStatusView, DesktopError, DesktopFacade, DesktopStateView, HistoryMoveView,
    MusicalPositionView, TransportAction, TransportView,
};

use runtime::AudioHost;

/// Managed lifetime state for the resident engine, audio host, and local MCP bridge.
pub struct DesktopRuntime {
    audio: Mutex<Option<AudioHost>>,
    bridge: Mutex<Option<BridgeServer>>,
    facade: DesktopFacade,
    _service: Arc<EngineServiceThread>,
}

impl Drop for DesktopRuntime {
    fn drop(&mut self) {
        if let Ok(audio) = self.audio.get_mut() {
            audio.take();
        }
        if let Ok(bridge) = self.bridge.get_mut() {
            bridge.take();
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum DesktopEvent {
    Revision {
        revision: u64,
        summary: Option<float_tools::DiffSummary>,
    },
    DraftsChanged {
        drafts: Vec<float_tools::DraftView>,
    },
    Transport {
        transport: TransportView,
    },
    Backend {
        backend: BackendStatusView,
    },
}

/// Builds and runs the Phase 0 desktop application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::apply_batch,
            commands::query_state,
            commands::subscribe_events,
            commands::import_media,
            commands::save_project,
            commands::query_peaks,
            commands::transport_control,
            commands::list_drafts,
            commands::adopt_draft,
            commands::reject_draft,
            commands::undo,
            commands::redo,
            commands::confirm_destructive,
        ])
        .setup(|app| {
            let project_dir = select_project_dir(app.handle())?;
            let (plan, load_notice) = approve_load_plan(app.handle(), &project_dir)?;
            let app_version = app.package_info().version.to_string();
            let (service, rt, decision) =
                open_project_service_from_plan(&project_dir, &app_version, plan)?;
            let sample_rate = service.snapshot()?.project().meta().sample_rate();
            let backend = Arc::new(Mutex::new(BackendStatusView {
                state: "starting".to_owned(),
                detail: "Opening default audio output".to_owned(),
                events: Vec::new(),
                sr_mode: Default::default(),
            }));
            let audio = AudioHost::start(rt, sample_rate, Arc::clone(&backend));
            let drafts = DraftStore::default();
            let tool_api = Arc::new(ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "desktop-ui",
                float_core::PermissionLevel::ExecuteSafe,
                None,
                drafts.clone(),
            ));
            let facade = DesktopFacade::new(
                Arc::clone(&service),
                tool_api,
                project_dir.clone(),
                app_version,
                load_notice.or_else(|| Some(format!("Project open decision: {decision:?}"))),
                backend,
            );
            let bridge = BridgeServer::start(&project_dir, Arc::clone(&service), drafts, None)?;
            app.manage(DesktopRuntime {
                audio: Mutex::new(Some(audio)),
                bridge: Mutex::new(Some(bridge)),
                facade: facade.clone(),
                _service: service,
            });
            spawn_event_pump(app.handle().clone(), facade);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run Float DAW desktop");
}

fn select_project_dir<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--project" {
            return args
                .next()
                .map(PathBuf::from)
                .ok_or_else(|| "--project requires a path".into());
        }
    }
    app.dialog()
        .file()
        .set_title("Open or create a Float DAW project directory")
        .blocking_pick_folder()
        .ok_or_else(|| -> Box<dyn std::error::Error> { "project selection was cancelled".into() })?
        .into_path()
        .map_err(Into::into)
}

fn approve_load_plan<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    project_dir: &std::path::Path,
) -> Result<(ProjectOpenPlan, Option<String>), Box<dyn std::error::Error>> {
    let plan = plan_project_open(project_dir);
    match &plan {
        ProjectOpenPlan::LoadBackup { reason, .. } => {
            let notice = format!(
                "Current project state was rejected:\n{reason:?}\n\nOpen the validated backup?"
            );
            let accepted = app
                .dialog()
                .message(&notice)
                .title("Float DAW backup available")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::YesNo)
                .blocking_show();
            if !accepted {
                return Err("backup project selection was declined".into());
            }
            Ok((plan, Some(notice)))
        }
        ProjectOpenPlan::EnterRecovery { reason } => {
            let notice = format!(
                "Float DAW cannot safely load this project:\n{reason:?}\n\nRecovery editing is a Phase 1 task."
            );
            app.dialog()
                .message(&notice)
                .title("Project recovery required")
                .kind(MessageDialogKind::Error)
                .buttons(MessageDialogButtons::Ok)
                .blocking_show();
            Err(notice.into())
        }
        _ => Ok((plan, None)),
    }
}

fn spawn_event_pump(app: tauri::AppHandle, facade: DesktopFacade) {
    std::thread::Builder::new()
        .name("float-ui-events".to_owned())
        .spawn(move || {
            let mut revision = None;
            let mut draft_ids = Vec::new();
            let mut backend = None;
            loop {
                let Ok(state) = facade.query_state() else {
                    break;
                };
                if revision != Some(state.revision) {
                    let summary = state
                        .history
                        .first()
                        .map(|entry| entry.diff_summary.clone());
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::Revision {
                            revision: state.revision,
                            summary,
                        },
                    );
                    revision = Some(state.revision);
                }
                if let Ok(drafts) = facade.list_drafts() {
                    let ids: Vec<_> = drafts.iter().map(|draft| draft.draft_id).collect();
                    if ids != draft_ids {
                        let _ = app.emit(
                            commands::event_name(),
                            DesktopEvent::DraftsChanged { drafts },
                        );
                        draft_ids = ids;
                    }
                }
                let _ = app.emit(
                    commands::event_name(),
                    DesktopEvent::Transport {
                        transport: state.transport,
                    },
                );
                if backend.as_ref() != Some(&state.backend) {
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::Backend {
                            backend: state.backend.clone(),
                        },
                    );
                    backend = Some(state.backend);
                }
                std::thread::sleep(Duration::from_millis(66));
            }
        })
        .expect("failed to spawn UI event pump");
}
