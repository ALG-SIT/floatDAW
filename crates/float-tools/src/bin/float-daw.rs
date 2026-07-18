//! Phase 0 standalone Float DAW MCP stdio server.

use float_core::PermissionLevel;
use std::path::PathBuf;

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
    float_tools::run_mcp_stdio_server(args.project, args.permission, args.no_audio).await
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
