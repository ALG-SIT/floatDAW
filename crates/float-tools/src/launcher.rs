use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

use crate::{
    BridgeClient, ProjectPersistence, ToolApi, ToolApiBackend, open_project_service, serve_stdio,
};
use float_core::PermissionLevel;
use float_engine::{AudioBackendAdapter, AudioOutputStream, CpalBackend, StreamRequest};

/// Runs the MCP stdio server in the current tokio context.
pub async fn run_mcp_stdio_server(
    project: PathBuf,
    permission: PermissionLevel,
    no_audio: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let app_version = env!("CARGO_PKG_VERSION");
    if let Some(bridge) = BridgeClient::discover(&project)? {
        eprintln!(
            "float-daw: project={:?} mode=resident-desktop-bridge permission=ProposeOnly",
            project
        );
        let backend: Arc<dyn ToolApiBackend> = Arc::new(bridge);
        serve_stdio(backend).await?;
        return Ok(());
    }

    let (service, rt, decision) = open_project_service(&project, app_version)?;
    eprintln!(
        "float-daw: project={:?} load_decision={decision:?}",
        project
    );

    let sample_rate = service.snapshot()?.project().meta().sample_rate();
    let audio_stream = if no_audio {
        drop(rt);
        None
    } else {
        let mut backend = CpalBackend::new();
        match backend.open_output(StreamRequest::stereo(sample_rate, 256), rt.into_callback()) {
            Ok(stream) => match stream.start() {
                Ok(()) => Some(stream),
                Err(error) => {
                    eprintln!(
                        "float-daw: audio output unavailable; continuing transport-only: {error}"
                    );
                    None
                }
            },
            Err(error) => {
                eprintln!(
                    "float-daw: audio output unavailable; continuing transport-only: {error}"
                );
                None
            }
        }
    };

    let mut api = ToolApi::new(
        Arc::clone(&service),
        Uuid::new_v4().to_string(),
        permission,
        Some(ProjectPersistence::new(&project, app_version)),
    );
    if let (Ok(worker), Ok(model)) = (
        std::env::var("FLOAT_ML_WORKER"),
        std::env::var("FLOAT_EMBEDDING_MODEL"),
    ) {
        api = api.with_embedding_worker(
            float_ml::MlWorkerSupervisor::new(float_ml::SupervisorConfig::new(&worker)),
            float_ml::EmbeddingModelSpec {
                model_id: "tool-api-embedding".to_owned(),
                model_version: "env".to_owned(),
                model_path: model.into(),
            },
        );
        if let Ok(param_model) = std::env::var("FLOAT_PARAM_MODEL") {
            api = api.with_param_model(float_ml::ParamModelSpec {
                model_id: "audio-to-parameters".to_owned(),
                model_version: "env".to_owned(),
                model_path: param_model.into(),
            });
        }
        if let Ok(refine_model) = std::env::var("FLOAT_REFINE_MODEL") {
            api = api.with_refine_model(float_ml::RefineModelSpec {
                model_id: "refine-adjustment".to_owned(),
                model_version: "env".to_owned(),
                model_path: refine_model.into(),
            });
        }
    }
    let api = Arc::new(api);
    let backend: Arc<dyn ToolApiBackend> = api;
    serve_stdio(backend).await?;

    drop(audio_stream);
    if let Ok(service) = Arc::try_unwrap(service) {
        service.shutdown()?;
    }
    Ok(())
}
