use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::*;
use float_core::{Batch, CommandKind, IntentScope, TrackId};
use float_dsp::AnalysisKind;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

const RUNTIME_START_TIMEOUT: Duration = Duration::from_secs(15);

fn absolute_project_path(project: &Path) -> Result<PathBuf, std::io::Error> {
    let absolute = if project.is_absolute() {
        project.to_path_buf()
    } else {
        std::env::current_dir()?.join(project)
    };
    Ok(std::fs::canonicalize(&absolute).unwrap_or(absolute))
}

fn adjacent_binary(name: &str, override_var: &str) -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os(override_var) {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("{override_var} does not name an installed binary"));
    }
    let current =
        std::env::current_exe().map_err(|_| "cannot locate float-daw executable".to_owned())?;
    let candidate = current.with_file_name(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    });
    candidate
        .is_file()
        .then_some(candidate)
        .ok_or_else(|| format!("required adjacent {name} runtime binary is unavailable"))
}

fn spawn_desktop_runtime(project: &Path, no_audio: bool) -> Result<Child, String> {
    let desktop = adjacent_binary("float-desktop", "FLOAT_DESKTOP_BINARY")?;
    let mut command = Command::new(desktop);
    command
        .arg("--headless")
        .arg("--project")
        .arg(project)
        .arg("--non-interactive")
        .arg("--automation-http-port")
        .arg("0");
    if no_audio {
        command.arg("--no-audio");
    }
    command.stdout(Stdio::null()).stderr(Stdio::inherit());
    command
        .spawn()
        .map_err(|_| "could not start the shared desktop runtime".to_owned())
}

fn shutdown_owned_runtime(project: &Path, child: &mut Child) {
    if let Ok(floatctl) = adjacent_binary("floatctl", "FLOATCTL_BINARY") {
        let mut shutdown = Command::new(floatctl)
            .arg("--project")
            .arg(project)
            .arg("shutdown")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(shutdown) = shutdown.as_mut() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if matches!(shutdown.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if matches!(shutdown.try_wait(), Ok(None)) {
                let _ = shutdown.kill();
                let _ = shutdown.wait();
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

// Ownership follows the stdio future, including discovery errors and cancellation.
struct OwnedRuntime {
    project: PathBuf,
    child: Child,
}

impl Drop for OwnedRuntime {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        shutdown_owned_runtime(&self.project, &mut self.child);
    }
}

struct FloatctlBackend {
    project: PathBuf,
    floatctl: PathBuf,
}

impl FloatctlBackend {
    fn invoke<T: DeserializeOwned>(&self, method: &str, params: Value) -> ToolResult<T> {
        let payload = json!({"method":method,"params":params});
        let output = Command::new(&self.floatctl)
            .arg("--error-json")
            .arg("--project")
            .arg(&self.project)
            .arg("agent_call")
            .arg(serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|_| {
                ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "Shared runtime is unavailable.",
                )
            })?;
        if !output.status.success() {
            if let Ok(error_body) = serde_json::from_slice::<Value>(&output.stderr)
                && let Some(tool_error) = error_body.get("tool_error")
                && let Ok(tool_error) = serde_json::from_value::<ToolError>(tool_error.clone())
            {
                return Err(tool_error);
            }
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Shared runtime could not execute the operation.",
            ));
        }
        serde_json::from_slice(&output.stdout).map_err(|_| {
            ToolError::new(
                ToolErrorCode::Internal,
                "Shared runtime returned an invalid result.",
            )
        })
    }
    fn enc<T: Serialize>(value: T) -> Value {
        serde_json::to_value(value).unwrap_or(Value::Null)
    }
}
macro_rules! call_typed {
    ($s:expr,$m:literal,$p:expr,$t:ty) => {
        $s.invoke::<$t>($m, FloatctlBackend::enc($p))
    };
}

impl ToolApiBackend for FloatctlBackend {
    fn get_project_overview(&self) -> ToolResult<ProjectOverview> {
        call_typed!(self, "get_project_overview", json!({}), ProjectOverview)
    }
    fn get_track_detail(&self, track_id: TrackId) -> ToolResult<TrackDetail> {
        call_typed!(
            self,
            "get_track_detail",
            json!({"track_id":track_id}),
            TrackDetail
        )
    }
    fn get_history(&self, n: usize) -> ToolResult<HistoryResult> {
        call_typed!(self, "get_history", json!({"n":n}), HistoryResult)
    }
    fn analyze_audio(
        &self,
        target: AnalysisTarget,
        kind: AnalysisKind,
    ) -> ToolResult<AnalyzeAudioResult> {
        call_typed!(
            self,
            "analyze_audio",
            json!({"target":target,"kind":kind}),
            AnalyzeAudioResult
        )
    }
    fn render_preview(&self, range: SampleRange) -> ToolResult<PreviewResult> {
        call_typed!(
            self,
            "render_preview",
            json!({"range":range}),
            PreviewResult
        )
    }
    fn compare_preview(
        &self,
        draft_id: Uuid,
        range: SampleRange,
    ) -> ToolResult<ComparePreviewResult> {
        call_typed!(
            self,
            "compare_preview",
            json!({"draft_id":draft_id,"range":range}),
            ComparePreviewResult
        )
    }
    fn explain_last_change(&self) -> ToolResult<ExplainResult> {
        call_typed!(self, "explain_last_change", json!({}), ExplainResult)
    }
    fn explain_command_batch(&self, batch: Batch) -> ToolResult<ExplainResult> {
        call_typed!(
            self,
            "explain_command_batch",
            json!({"batch":batch}),
            ExplainResult
        )
    }
    fn get_parameter_metadata(&self) -> ToolResult<Vec<ParameterMetadata>> {
        call_typed!(
            self,
            "get_parameter_metadata",
            json!({}),
            Vec<ParameterMetadata>
        )
    }
    fn get_fx_proposal_context(
        &self,
        scope: IntentScope,
        parent_draft_id: Option<Uuid>,
    ) -> ToolResult<FxProposalContext> {
        call_typed!(
            self,
            "get_fx_proposal_context",
            json!({"scope":scope,"parent_draft_id":parent_draft_id}),
            FxProposalContext
        )
    }
    fn semantic_similarity_search(
        &self,
        target: AnalysisTarget,
        limit: usize,
    ) -> ToolResult<SemanticSearchResult> {
        call_typed!(
            self,
            "semantic_similarity_search",
            json!({"target":target,"limit":limit}),
            SemanticSearchResult
        )
    }
    fn semantic_diversify_proposals(
        &self,
        draft_ids: Vec<Uuid>,
        range: SampleRange,
    ) -> ToolResult<SemanticDiversifyResult> {
        call_typed!(
            self,
            "semantic_diversify_proposals",
            json!({"draft_ids":draft_ids,"range":range}),
            SemanticDiversifyResult
        )
    }
    fn estimate_intent_vector(
        &self,
        intent: float_core::CreativeIntentId,
    ) -> ToolResult<IntentVectorEstimate> {
        call_typed!(
            self,
            "estimate_intent_vector",
            json!({"intent":intent}),
            IntentVectorEstimate
        )
    }
    fn propose_fx_chain(&self, request: FxChainProposal) -> ToolResult<FxProposalResult> {
        call_typed!(
            self,
            "propose_fx_chain",
            Self::enc(request),
            FxProposalResult
        )
    }
    fn propose_commands(
        &self,
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
    ) -> ToolResult<ProposalResult> {
        call_typed!(
            self,
            "propose_commands",
            json!({"batch":batch,"intent_ref":intent_ref}),
            ProposalResult
        )
    }
    fn refine_draft(
        &self,
        parent_draft_id: Uuid,
        routing: float_core::RefineRouting,
        batch_delta: Batch,
        rationale_ref: Option<String>,
        use_model: bool,
        preview_range: Option<SampleRange>,
    ) -> ToolResult<FxProposalResult> {
        call_typed!(
            self,
            "refine_draft",
            json!({"parent_draft_id":parent_draft_id,"routing":routing,"batch_delta":batch_delta,"rationale_ref":rationale_ref,"use_model":use_model,"preview_range":preview_range}),
            FxProposalResult
        )
    }
    fn execute_commands(&self, batch: Batch) -> ToolResult<CommitView> {
        let rev = self.get_project_overview()?.revision;
        call_typed!(
            self,
            "execute_commands",
            json!({"batch":batch,"expected_revision":rev}),
            CommitView
        )
    }
    fn adopt_draft(&self, draft_id: Uuid) -> ToolResult<CommitView> {
        call_typed!(
            self,
            "adopt_draft",
            json!({"draft_id":draft_id}),
            CommitView
        )
    }
    fn reject_draft(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        call_typed!(
            self,
            "reject_draft",
            json!({"draft_id":draft_id}),
            RejectDraftResult
        )
    }
    fn transport_play(&self) -> ToolResult<TransportStateView> {
        call_typed!(self, "transport_play", json!({}), TransportStateView)
    }
    fn transport_stop(&self) -> ToolResult<TransportStateView> {
        call_typed!(self, "transport_stop", json!({}), TransportStateView)
    }
    fn transport_seek(&self, sample: u64) -> ToolResult<TransportStateView> {
        call_typed!(
            self,
            "transport_seek",
            json!({"sample":sample}),
            TransportStateView
        )
    }
    fn transport_set_loop(
        &self,
        enabled: bool,
        start_sample: u64,
        end_sample: u64,
    ) -> ToolResult<TransportStateView> {
        call_typed!(
            self,
            "transport_set_loop",
            json!({"enabled":enabled,"start_sample":start_sample,"end_sample":end_sample}),
            TransportStateView
        )
    }
    fn get_capabilities(&self) -> ToolResult<Capabilities> {
        call_typed!(self, "get_capabilities", json!({}), Capabilities)
    }
    fn get_command_schema(&self, kind: CommandKind) -> ToolResult<CommandSchemaResult> {
        call_typed!(
            self,
            "get_command_schema",
            json!({"kind":kind}),
            CommandSchemaResult
        )
    }
    fn get_partner_metrics(&self) -> ToolResult<PartnerMetrics> {
        call_typed!(self, "get_partner_metrics", json!({}), PartnerMetrics)
    }
    fn agent_call(&self, method: &str, params: Value) -> ToolResult<Value> {
        self.invoke(method, params)
    }
    fn get_agent_tools(&self) -> ToolResult<Vec<AgentToolDescription>> {
        self.invoke("get_agent_tools", json!({}))
    }
}

/// Runs the MCP stdio server in the current tokio context.
pub async fn run_mcp_stdio_server(
    project: PathBuf,
    no_audio: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let project = absolute_project_path(&project)?;
    if let Some(bridge) = BridgeClient::discover(&project)?
        && bridge.get_capabilities().is_ok()
    {
        eprintln!(
            "float-daw: project={:?} mode=resident-desktop-bridge permission=ExecuteSafe",
            project
        );
        let backend: Arc<dyn ToolApiBackend> = Arc::new(bridge);
        serve_stdio(backend).await?;
        return Ok(());
    }
    let floatctl_backend = Arc::new(FloatctlBackend {
        project: project.clone(),
        floatctl: adjacent_binary("floatctl", "FLOATCTL_BINARY").map_err(std::io::Error::other)?,
    });
    // floatctl resolves single-file projects to their working-copy directory, so a successful
    // read-only overview is also the portable resident-runtime probe on Windows.
    let existing_runtime = floatctl_backend.get_project_overview().is_ok();
    let mut owned_runtime = if existing_runtime {
        None
    } else {
        Some(OwnedRuntime {
            project: project.clone(),
            child: spawn_desktop_runtime(&project, no_audio).map_err(std::io::Error::other)?,
        })
    };
    let deadline = Instant::now() + RUNTIME_START_TIMEOUT;
    loop {
        if let Some(bridge) = BridgeClient::discover(&project)?
            && bridge.get_capabilities().is_ok()
        {
            eprintln!(
                "float-daw: project={:?} mode=desktop-bridge permission=ExecuteSafe",
                project
            );
            let backend: Arc<dyn ToolApiBackend> = Arc::new(bridge);
            let result = serve_stdio(backend).await;
            result?;
            return Ok(());
        }
        if floatctl_backend.get_project_overview().is_ok() {
            let backend: Arc<dyn ToolApiBackend> = floatctl_backend.clone();
            let result = serve_stdio(backend).await;
            result?;
            return Ok(());
        }
        if let Some(runtime) = owned_runtime.as_mut()
            && runtime.child.try_wait()?.is_some()
        {
            return Err(
                std::io::Error::other("desktop runtime exited before becoming available").into(),
            );
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::other(
                "desktop runtime did not become available before timeout",
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn owned_runtime_is_reaped_on_early_error() {
        let temp = tempfile::tempdir().unwrap();
        let child = Command::new("sh")
            .args(["-c", "exec sleep 600"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let fail_after_spawn = || -> Result<(), std::io::Error> {
            let _owned = OwnedRuntime {
                project: temp.path().join("absent"),
                child,
            };
            Err(std::io::Error::other("discovery failed"))
        };
        assert!(fail_after_spawn().is_err());
        let status = Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "owned child remained after an early error"
        );
    }

    #[test]
    fn project_paths_are_absolute_and_resolve_existing_directories() {
        let temp = tempfile::tempdir().unwrap();
        let relative = temp.path().join("project");
        std::fs::create_dir(&relative).unwrap();
        let resolved = absolute_project_path(&relative).unwrap();
        assert!(resolved.is_absolute());
        assert_eq!(resolved, std::fs::canonicalize(relative).unwrap());
    }

    #[test]
    fn unresolved_project_paths_still_become_absolute() {
        let resolved = absolute_project_path(Path::new("missing-project")).unwrap();
        assert!(resolved.is_absolute());
        assert!(resolved.ends_with("missing-project"));
    }
}
