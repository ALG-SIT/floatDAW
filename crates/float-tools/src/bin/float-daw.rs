//! Phase 0 standalone Float DAW MCP stdio server.

use std::path::PathBuf;
use std::sync::Arc;

use float_core::PermissionLevel;
use float_engine::{AudioBackendAdapter, AudioOutputStream, CpalBackend, StreamRequest};
use float_tools::{
    BridgeClient, ProjectPersistence, ToolApi, ToolApiBackend, open_project_service, serve_stdio,
};
use uuid::Uuid;

struct Args {
    project: PathBuf,
    permission: PermissionLevel,
    no_audio: bool,
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("float-daw: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let app_version = env!("CARGO_PKG_VERSION");
    if let Some(bridge) = BridgeClient::discover(&args.project)? {
        eprintln!(
            "float-daw: project={:?} mode=resident-desktop-bridge permission=ProposeOnly",
            args.project
        );
        let backend: Arc<dyn ToolApiBackend> = Arc::new(bridge);
        serve_stdio(backend).await?;
        return Ok(());
    }

    let (service, rt, decision) = open_project_service(&args.project, app_version)?;
    eprintln!(
        "float-daw: project={:?} load_decision={decision:?}",
        args.project
    );

    let sample_rate = service.snapshot()?.project().meta().sample_rate();
    let audio_stream = if args.no_audio {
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
        args.permission,
        Some(ProjectPersistence::new(&args.project, app_version)),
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

fn parse_args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut mcp_stdio = false;
    let mut project = None;
    let mut permission = PermissionLevel::ProposeOnly;
    let mut no_audio = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp-stdio" => mcp_stdio = true,
            "--project" => {
                project = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--project requires a path".to_owned())?,
                ));
            }
            "--permission" => {
                permission = match args
                    .next()
                    .ok_or_else(|| "--permission requires a value".to_owned())?
                    .as_str()
                {
                    "propose-only" => PermissionLevel::ProposeOnly,
                    "execute-safe" => PermissionLevel::ExecuteSafe,
                    value => {
                        return Err(format!(
                            "unsupported permission {value:?}; use propose-only or execute-safe"
                        ));
                    }
                };
            }
            "--no-audio" => no_audio = true,
            "--help" | "-h" => {
                return Err("usage: float-daw --mcp-stdio --project PATH \
                     [--permission propose-only|execute-safe] [--no-audio]"
                    .to_owned());
            }
            value => return Err(format!("unknown argument {value:?}")),
        }
    }

    if !mcp_stdio {
        return Err("--mcp-stdio is required in Phase 0".to_owned());
    }
    Ok(Args {
        project: project.ok_or_else(|| "--project PATH is required".to_owned())?,
        permission,
        no_audio,
    })
}
