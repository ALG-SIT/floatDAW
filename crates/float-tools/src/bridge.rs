//! Local Phase 0 bridge between MCP stdio and the resident desktop Tool API.

use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(unix)]
use float_core::PermissionLevel;
use float_core::{Batch, CommandKind, IntentScope, TrackId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

#[cfg(unix)]
use crate::ToolApi;
use crate::{
    AgentCall, AgentToolDescription, AnalysisTarget, AnalyzeAudioResult, Capabilities,
    CommandSchemaResult, CommitView, ComparePreviewResult, DraftStore, ExplainResult,
    FxChainProposal, FxProposalContext, FxProposalResult, HistoryResult, IntentVectorEstimate,
    ParameterMetadata, PartnerMetrics, PreviewResult, ProjectOverview, ProjectPersistence,
    ProposalResult, RejectDraftResult, SampleRange, SemanticDiversifyResult, SemanticSearchResult,
    ToolApiBackend, ToolError, ToolErrorCode, ToolResult, TrackDetail, TransportStateView,
};
use float_dsp::AnalysisKind;

const BRIDGE_DIR: &str = ".floatdaw";
const DISCOVERY_FILE: &str = "bridge.json";
#[cfg(unix)]
const MAX_BRIDGE_LINE_BYTES: usize = 1024 * 1024;
#[cfg(unix)]
const MAX_BRIDGE_CLIENTS: usize = 32;

/// On-disk discovery data for one running desktop project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeDiscovery {
    /// Absolute local socket path.
    pub socket_path: PathBuf,
    /// Per-desktop-launch bearer token.
    pub token: String,
    /// Desktop process identifier for diagnostics.
    pub pid: u32,
}

/// Local bridge startup, discovery, or transport failure.
#[derive(Debug, Error)]
pub enum BridgeError {
    /// A filesystem or local socket operation failed.
    #[error("{operation} failed for {path}: {source}")]
    Io {
        /// Operation being attempted.
        operation: &'static str,
        /// Path involved in the operation.
        path: PathBuf,
        /// Underlying operating-system error.
        #[source]
        source: std::io::Error,
    },
    /// Discovery JSON was invalid.
    #[error("invalid bridge discovery file {path}: {source}")]
    Discovery {
        /// Invalid discovery file.
        path: PathBuf,
        /// JSON decoding failure.
        #[source]
        source: serde_json::Error,
    },
    /// The bridge returned malformed data.
    #[error("invalid bridge response: {0}")]
    Protocol(String),
    /// Windows named-pipe transport is intentionally deferred to Phase 1.
    #[error("the Windows named-pipe bridge is not implemented in Phase 0")]
    WindowsNamedPipePlanned,
}

#[cfg(unix)]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BridgeEnvelope {
    token: String,
    session_id: String,
    request: BridgeRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", content = "input", rename_all = "snake_case")]
enum BridgeRequest {
    AgentCall {
        call: AgentCall,
    },
    GetProjectOverview,
    GetTrackDetail {
        track_id: TrackId,
    },
    GetHistory {
        n: usize,
    },
    AnalyzeAudio {
        target: AnalysisTarget,
        kind: AnalysisKind,
    },
    RenderPreview {
        range: SampleRange,
    },
    ComparePreview {
        draft_id: Uuid,
        range: SampleRange,
    },
    ExplainLastChange,
    ExplainCommandBatch {
        batch: Batch,
    },
    GetParameterMetadata,
    GetFxProposalContext {
        scope: IntentScope,
        parent_draft_id: Option<Uuid>,
    },
    SemanticSimilaritySearch {
        target: AnalysisTarget,
        limit: usize,
    },
    SemanticDiversifyProposals {
        draft_ids: Vec<Uuid>,
        range: SampleRange,
    },
    EstimateIntentVector {
        intent: float_core::CreativeIntentId,
    },
    ProposeFxChain {
        request: FxChainProposal,
    },
    ProposeCommands {
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
    },
    RefineDraft {
        parent_draft_id: Uuid,
        routing: float_core::RefineRouting,
        batch_delta: Batch,
        rationale_ref: Option<String>,
        use_model: Option<bool>,
        preview_range: Option<SampleRange>,
    },
    ExecuteCommands {
        batch: Batch,
    },
    AdoptDraft {
        draft_id: Uuid,
    },
    RejectDraft {
        draft_id: Uuid,
    },
    TransportPlay,
    TransportStop,
    TransportSeek {
        sample: u64,
    },
    TransportSetLoop {
        enabled: bool,
        start_sample: u64,
        end_sample: u64,
    },
    GetCapabilities,
    GetCommandSchema {
        kind: CommandKind,
    },
    GetPartnerMetrics,
}

#[cfg(unix)]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BridgeReply {
    result: Option<Value>,
    error: Option<ToolError>,
}

#[cfg(unix)]
impl BridgeReply {
    fn from_result<T: Serialize>(result: ToolResult<T>) -> Self {
        match result {
            Ok(value) => match serde_json::to_value(value) {
                Ok(value) => Self {
                    result: Some(value),
                    error: None,
                },
                Err(error) => Self::error(protocol_tool_error(error.to_string())),
            },
            Err(error) => Self::error(error),
        }
    }

    fn error(error: ToolError) -> Self {
        Self {
            result: None,
            error: Some(error),
        }
    }
}

/// MCP-side client that forwards Tool API calls to a running desktop process.
#[derive(Clone, Debug)]
pub struct BridgeClient {
    #[cfg(unix)]
    discovery: BridgeDiscovery,
    #[cfg(unix)]
    session_id: String,
}

impl BridgeClient {
    /// Discovers a resident desktop bridge for the requested project.
    pub fn discover(project_dir: impl AsRef<Path>) -> Result<Option<Self>, BridgeError> {
        let path = discovery_path(project_dir.as_ref());
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(BridgeError::Io {
                    operation: "read bridge discovery",
                    path,
                    source,
                });
            }
        };
        let discovery: BridgeDiscovery =
            serde_json::from_slice(&bytes).map_err(|source| BridgeError::Discovery {
                path: path.clone(),
                source,
            })?;
        #[cfg(windows)]
        {
            let _ = discovery;
            Ok(None)
        }
        #[cfg(unix)]
        {
            if !discovery.socket_path.exists() {
                return Ok(None);
            }
            if std::os::unix::net::UnixStream::connect(&discovery.socket_path).is_err() {
                return Ok(None);
            }
            Ok(Some(Self {
                discovery,
                session_id: Uuid::new_v4().to_string(),
            }))
        }
    }

    #[cfg(unix)]
    fn call<T: DeserializeOwned>(&self, request: BridgeRequest) -> ToolResult<T> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        let mut stream = UnixStream::connect(&self.discovery.socket_path).map_err(|error| {
            protocol_tool_error(format!("failed to connect to resident bridge: {error}"))
        })?;
        let envelope = BridgeEnvelope {
            token: self.discovery.token.clone(),
            session_id: self.session_id.clone(),
            request,
        };
        serde_json::to_writer(&mut stream, &envelope)
            .and_then(|()| {
                stream.write_all(b"\n").map_err(serde_json::Error::io)?;
                stream.flush().map_err(serde_json::Error::io)
            })
            .map_err(|error| protocol_tool_error(error.to_string()))?;
        let mut line = String::new();
        BufReader::new(stream)
            .read_line(&mut line)
            .map_err(|error| protocol_tool_error(error.to_string()))?;
        let reply: BridgeReply =
            serde_json::from_str(&line).map_err(|error| protocol_tool_error(error.to_string()))?;
        if let Some(error) = reply.error {
            return Err(error);
        }
        serde_json::from_value(
            reply
                .result
                .ok_or_else(|| protocol_tool_error("bridge response had no result"))?,
        )
        .map_err(|error| protocol_tool_error(error.to_string()))
    }

    #[cfg(windows)]
    fn call<T: DeserializeOwned>(&self, _request: BridgeRequest) -> ToolResult<T> {
        Err(protocol_tool_error(
            BridgeError::WindowsNamedPipePlanned.to_string(),
        ))
    }
}

impl ToolApiBackend for BridgeClient {
    fn get_agent_tools(&self) -> ToolResult<Vec<AgentToolDescription>> {
        self.call(BridgeRequest::AgentCall {
            call: AgentCall {
                method: "get_agent_tools".to_owned(),
                params: serde_json::json!({}),
            },
        })
    }

    fn agent_call(&self, method: &str, params: Value) -> ToolResult<Value> {
        self.call(BridgeRequest::AgentCall {
            call: AgentCall {
                method: method.to_owned(),
                params,
            },
        })
    }

    fn get_project_overview(&self) -> ToolResult<ProjectOverview> {
        self.call(BridgeRequest::GetProjectOverview)
    }

    fn get_track_detail(&self, track_id: TrackId) -> ToolResult<TrackDetail> {
        self.call(BridgeRequest::GetTrackDetail { track_id })
    }

    fn get_history(&self, n: usize) -> ToolResult<HistoryResult> {
        self.call(BridgeRequest::GetHistory { n })
    }

    fn analyze_audio(
        &self,
        target: AnalysisTarget,
        kind: AnalysisKind,
    ) -> ToolResult<AnalyzeAudioResult> {
        self.call(BridgeRequest::AnalyzeAudio { target, kind })
    }

    fn render_preview(&self, range: SampleRange) -> ToolResult<PreviewResult> {
        self.call(BridgeRequest::RenderPreview { range })
    }

    fn compare_preview(
        &self,
        draft_id: Uuid,
        range: SampleRange,
    ) -> ToolResult<ComparePreviewResult> {
        self.call(BridgeRequest::ComparePreview { draft_id, range })
    }

    fn explain_last_change(&self) -> ToolResult<ExplainResult> {
        self.call(BridgeRequest::ExplainLastChange)
    }

    fn explain_command_batch(&self, batch: Batch) -> ToolResult<ExplainResult> {
        self.call(BridgeRequest::ExplainCommandBatch { batch })
    }

    fn get_parameter_metadata(&self) -> ToolResult<Vec<ParameterMetadata>> {
        self.call(BridgeRequest::GetParameterMetadata)
    }

    fn get_fx_proposal_context(
        &self,
        scope: IntentScope,
        parent_draft_id: Option<Uuid>,
    ) -> ToolResult<FxProposalContext> {
        self.call(BridgeRequest::GetFxProposalContext {
            scope,
            parent_draft_id,
        })
    }

    fn semantic_similarity_search(
        &self,
        target: AnalysisTarget,
        limit: usize,
    ) -> ToolResult<SemanticSearchResult> {
        self.call(BridgeRequest::SemanticSimilaritySearch { target, limit })
    }

    fn semantic_diversify_proposals(
        &self,
        draft_ids: Vec<Uuid>,
        range: SampleRange,
    ) -> ToolResult<SemanticDiversifyResult> {
        self.call(BridgeRequest::SemanticDiversifyProposals { draft_ids, range })
    }

    fn estimate_intent_vector(
        &self,
        intent: float_core::CreativeIntentId,
    ) -> ToolResult<IntentVectorEstimate> {
        self.call(BridgeRequest::EstimateIntentVector { intent })
    }

    fn propose_fx_chain(&self, request: FxChainProposal) -> ToolResult<FxProposalResult> {
        self.call(BridgeRequest::ProposeFxChain { request })
    }

    fn propose_commands(
        &self,
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
    ) -> ToolResult<ProposalResult> {
        self.call(BridgeRequest::ProposeCommands { batch, intent_ref })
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
        self.call(BridgeRequest::RefineDraft {
            parent_draft_id,
            routing,
            batch_delta,
            rationale_ref,
            use_model: Some(use_model),
            preview_range,
        })
    }

    fn execute_commands(&self, batch: Batch) -> ToolResult<CommitView> {
        self.call(BridgeRequest::ExecuteCommands { batch })
    }

    fn adopt_draft(&self, draft_id: Uuid) -> ToolResult<CommitView> {
        self.call(BridgeRequest::AdoptDraft { draft_id })
    }

    fn reject_draft(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        self.call(BridgeRequest::RejectDraft { draft_id })
    }

    fn transport_play(&self) -> ToolResult<TransportStateView> {
        self.call(BridgeRequest::TransportPlay)
    }

    fn transport_stop(&self) -> ToolResult<TransportStateView> {
        self.call(BridgeRequest::TransportStop)
    }

    fn transport_seek(&self, sample: u64) -> ToolResult<TransportStateView> {
        self.call(BridgeRequest::TransportSeek { sample })
    }

    fn transport_set_loop(
        &self,
        enabled: bool,
        start_sample: u64,
        end_sample: u64,
    ) -> ToolResult<TransportStateView> {
        self.call(BridgeRequest::TransportSetLoop {
            enabled,
            start_sample,
            end_sample,
        })
    }

    fn get_capabilities(&self) -> ToolResult<Capabilities> {
        self.call(BridgeRequest::GetCapabilities)
    }

    fn get_command_schema(&self, kind: CommandKind) -> ToolResult<CommandSchemaResult> {
        self.call(BridgeRequest::GetCommandSchema { kind })
    }

    fn get_partner_metrics(&self) -> ToolResult<PartnerMetrics> {
        self.call(BridgeRequest::GetPartnerMetrics)
    }
}

/// Resident local bridge server and discovery-file lifetime guard.
pub struct BridgeServer {
    #[cfg(unix)]
    stop: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(unix)]
    thread: Option<std::thread::JoinHandle<()>>,
    discovery_path: PathBuf,
    socket_path: PathBuf,
}

impl BridgeServer {
    /// Starts a project-local discovery endpoint backed by the resident Service thread.
    #[cfg(unix)]
    pub fn start(
        project_dir: impl AsRef<Path>,
        service: Arc<float_engine::EngineServiceThread>,
        drafts: DraftStore,
        persistence: Option<ProjectPersistence>,
    ) -> Result<Self, BridgeError> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::net::UnixListener;

        let project_dir = project_dir.as_ref();
        let bridge_dir = project_dir.join(BRIDGE_DIR);
        std::fs::create_dir_all(&bridge_dir).map_err(|source| BridgeError::Io {
            operation: "create bridge directory",
            path: bridge_dir.clone(),
            source,
        })?;
        let socket_path = std::env::temp_dir().join(format!("float-daw-{}.sock", Uuid::new_v4()));
        let listener = UnixListener::bind(&socket_path).map_err(|source| BridgeError::Io {
            operation: "bind Unix bridge socket",
            path: socket_path.clone(),
            source,
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|source| BridgeError::Io {
                operation: "configure Unix bridge socket",
                path: socket_path.clone(),
                source,
            })?;

        let discovery = BridgeDiscovery {
            socket_path: socket_path.clone(),
            token: Uuid::new_v4().to_string(),
            pid: std::process::id(),
        };
        let discovery_path = discovery_path(project_dir);
        let discovery_tmp = bridge_dir.join(format!("bridge-{}.tmp", Uuid::new_v4()));
        let mut discovery_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&discovery_tmp)
            .map_err(|source| BridgeError::Io {
                operation: "create bridge discovery",
                path: discovery_tmp.clone(),
                source,
            })?;
        serde_json::to_writer_pretty(&mut discovery_file, &discovery).map_err(|source| {
            BridgeError::Discovery {
                path: discovery_tmp.clone(),
                source,
            }
        })?;
        discovery_file
            .write_all(b"\n")
            .and_then(|()| discovery_file.sync_all())
            .map_err(|source| BridgeError::Io {
                operation: "write bridge discovery",
                path: discovery_tmp.clone(),
                source,
            })?;
        std::fs::rename(&discovery_tmp, &discovery_path).map_err(|source| BridgeError::Io {
            operation: "publish bridge discovery",
            path: discovery_path.clone(),
            source,
        })?;

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let token = discovery.token;
        let thread = std::thread::Builder::new()
            .name("float-mcp-bridge".to_owned())
            .spawn(move || {
                bridge_accept_loop(listener, stop_thread, token, service, drafts, persistence);
            })
            .map_err(|source| BridgeError::Io {
                operation: "spawn bridge server",
                path: socket_path.clone(),
                source,
            })?;

        Ok(Self {
            stop,
            thread: Some(thread),
            discovery_path,
            socket_path,
        })
    }

    /// Windows named-pipe transport placeholder for Phase 1.
    #[cfg(windows)]
    pub fn start(
        project_dir: impl AsRef<Path>,
        _service: Arc<float_engine::EngineServiceThread>,
        _drafts: DraftStore,
        _persistence: Option<ProjectPersistence>,
    ) -> Result<Self, BridgeError> {
        Ok(Self {
            discovery_path: discovery_path(project_dir.as_ref()),
            socket_path: PathBuf::new(),
        })
    }
}

#[cfg(unix)]
fn bridge_accept_loop(
    listener: std::os::unix::net::UnixListener,
    stop: Arc<std::sync::atomic::AtomicBool>,
    token: String,
    service: Arc<float_engine::EngineServiceThread>,
    drafts: DraftStore,
    persistence: Option<ProjectPersistence>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let active_clients = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .is_err()
                {
                    continue;
                }
                if active_clients.fetch_add(1, Ordering::AcqRel) >= MAX_BRIDGE_CLIENTS {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let service = Arc::clone(&service);
                let drafts = drafts.clone();
                let persistence = persistence.clone();
                let token = token.clone();
                let clients = Arc::clone(&active_clients);
                let spawn = std::thread::Builder::new()
                    .name("float-mcp-bridge-client".to_owned())
                    .spawn(move || {
                        handle_bridge_stream(stream, &token, service, drafts, persistence);
                        clients.fetch_sub(1, Ordering::AcqRel);
                    });
                if spawn.is_err() {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                continue;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[cfg(unix)]
fn handle_bridge_stream(
    mut stream: std::os::unix::net::UnixStream,
    token: &str,
    service: Arc<float_engine::EngineServiceThread>,
    drafts: DraftStore,
    persistence: Option<ProjectPersistence>,
) {
    use std::io::{BufRead, BufReader, Read, Write};

    if !peer_is_same_user(&stream) {
        let reply = BridgeReply::error(ToolError::new(
            ToolErrorCode::PermissionDenied,
            "The local bridge peer user was rejected.",
        ));
        if serde_json::to_writer(&mut stream, &reply).is_ok() {
            let _ = stream.write_all(b"\n");
        }
        return;
    }

    let mut line = String::new();
    let read = stream
        .try_clone()
        .map(BufReader::new)
        .and_then(|mut reader| {
            (&mut reader)
                .take((MAX_BRIDGE_LINE_BYTES + 1) as u64)
                .read_line(&mut line)
        });
    let reply = match read {
        Ok(0) => return,
        Ok(bytes) if bytes > MAX_BRIDGE_LINE_BYTES || !line.ends_with('\n') => BridgeReply::error(
            protocol_tool_error("bridge request exceeds the line limit or timed out".to_owned()),
        ),
        Ok(_) => match serde_json::from_str::<BridgeEnvelope>(&line) {
            Ok(envelope) if envelope.token == token => {
                let api = ToolApi::new_with_draft_store(
                    service,
                    envelope.session_id,
                    PermissionLevel::ExecuteSafe,
                    persistence,
                    drafts,
                );
                dispatch(&api, envelope.request)
            }
            Ok(_) => BridgeReply::error(
                ToolError::new(
                    ToolErrorCode::PermissionDenied,
                    "The local bridge token was rejected.",
                )
                .with_hint("Rediscover the running Float DAW project."),
            ),
            Err(error) => BridgeReply::error(protocol_tool_error(error.to_string())),
        },
        Err(error) => BridgeReply::error(protocol_tool_error(error.to_string())),
    };
    if serde_json::to_writer(&mut stream, &reply).is_ok() {
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
fn peer_is_same_user(stream: &std::os::unix::net::UnixStream) -> bool {
    nix::unistd::getpeereid(stream)
        .map(|(uid, _)| uid == nix::unistd::geteuid())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn peer_is_same_user(stream: &std::os::unix::net::UnixStream) -> bool {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

    getsockopt(stream, PeerCredentials)
        .map(|credentials| credentials.uid() == nix::unistd::geteuid().as_raw())
        .unwrap_or(false)
}

#[cfg(all(
    unix,
    not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "linux"
    ))
))]
fn peer_is_same_user(_stream: &std::os::unix::net::UnixStream) -> bool {
    false
}

#[cfg(unix)]
fn dispatch(api: &ToolApi, request: BridgeRequest) -> BridgeReply {
    match request {
        BridgeRequest::AgentCall { call } => {
            BridgeReply::from_result(api.agent_call(&call.method, call.params))
        }
        BridgeRequest::GetProjectOverview => BridgeReply::from_result(api.get_project_overview()),
        BridgeRequest::GetTrackDetail { track_id } => {
            BridgeReply::from_result(api.get_track_detail(track_id))
        }
        BridgeRequest::GetHistory { n } => BridgeReply::from_result(api.get_history(n)),
        BridgeRequest::AnalyzeAudio { target, kind } => {
            BridgeReply::from_result(api.analyze_audio(target, kind))
        }
        BridgeRequest::RenderPreview { range } => {
            BridgeReply::from_result(api.render_preview(range))
        }
        BridgeRequest::ComparePreview { draft_id, range } => {
            BridgeReply::from_result(api.compare_preview(draft_id, range))
        }
        BridgeRequest::ExplainLastChange => BridgeReply::from_result(api.explain_last_change()),
        BridgeRequest::ExplainCommandBatch { batch } => {
            BridgeReply::from_result(api.explain_command_batch(batch))
        }
        BridgeRequest::GetParameterMetadata => {
            BridgeReply::from_result(api.get_parameter_metadata())
        }
        BridgeRequest::GetFxProposalContext {
            scope,
            parent_draft_id,
        } => BridgeReply::from_result(api.get_fx_proposal_context(scope, parent_draft_id)),
        BridgeRequest::SemanticSimilaritySearch { target, limit } => {
            BridgeReply::from_result(api.semantic_similarity_search(target, limit))
        }
        BridgeRequest::SemanticDiversifyProposals { draft_ids, range } => {
            BridgeReply::from_result(api.semantic_diversify_proposals(draft_ids, range))
        }
        BridgeRequest::EstimateIntentVector { intent } => {
            BridgeReply::from_result(api.estimate_intent_vector(intent))
        }
        BridgeRequest::ProposeFxChain { request } => {
            BridgeReply::from_result(api.propose_fx_chain(request))
        }
        BridgeRequest::ProposeCommands { batch, intent_ref } => {
            BridgeReply::from_result(api.propose_commands(batch, intent_ref))
        }
        BridgeRequest::RefineDraft {
            parent_draft_id,
            routing,
            batch_delta,
            rationale_ref,
            use_model,
            preview_range,
        } => BridgeReply::from_result(api.refine_draft(
            parent_draft_id,
            routing,
            batch_delta,
            rationale_ref,
            use_model.unwrap_or(false),
            preview_range,
        )),
        BridgeRequest::ExecuteCommands { batch } => {
            BridgeReply::from_result(api.execute_commands(batch))
        }
        BridgeRequest::AdoptDraft { draft_id } => {
            BridgeReply::from_result(api.adopt_draft(draft_id))
        }
        BridgeRequest::RejectDraft { draft_id } => {
            BridgeReply::from_result(api.reject_draft(draft_id))
        }
        BridgeRequest::TransportPlay => BridgeReply::from_result(api.transport_play()),
        BridgeRequest::TransportStop => BridgeReply::from_result(api.transport_stop()),
        BridgeRequest::TransportSeek { sample } => {
            BridgeReply::from_result(api.transport_seek(sample))
        }
        BridgeRequest::TransportSetLoop {
            enabled,
            start_sample,
            end_sample,
        } => BridgeReply::from_result(api.transport_set_loop(enabled, start_sample, end_sample)),
        BridgeRequest::GetCapabilities => BridgeReply::from_result(api.get_capabilities()),
        BridgeRequest::GetCommandSchema { kind } => {
            BridgeReply::from_result(api.get_command_schema(kind))
        }
        BridgeRequest::GetPartnerMetrics => BridgeReply::from_result(api.get_partner_metrics()),
    }
}

#[cfg(unix)]
impl Drop for BridgeServer {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;

        self.stop.store(true, Ordering::Release);
        let _ = std::os::unix::net::UnixStream::connect(&self.socket_path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.discovery_path);
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

#[cfg(windows)]
impl Drop for BridgeServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.discovery_path);
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

fn discovery_path(project_dir: &Path) -> PathBuf {
    project_dir.join(BRIDGE_DIR).join(DISCOVERY_FILE)
}

fn protocol_tool_error(message: impl Into<String>) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The resident Float DAW bridge could not complete the request.",
    )
    .with_detail("reason", Value::String(message.into()))
}

#[cfg(test)]
mod agent_call_tests {
    use super::*;
    use float_core::{
        AddTrack, Command, CommandBus, MixerState, Project, ProjectId, ProjectMeta, TempoMap,
        TimeSignature, TrackId, TrackKind,
    };
    use float_engine::EngineService;
    use std::collections::HashMap;

    #[test]
    fn agent_call_bridge_request_preserves_the_shared_call_contract() {
        let request = BridgeRequest::AgentCall {
            call: AgentCall {
                method: "read_production_skill".to_owned(),
                params: serde_json::json!({"skill_id": "evaluation"}),
            },
        };
        let encoded = serde_json::to_value(&request).expect("serialize bridge request");
        assert_eq!(
            encoded,
            serde_json::json!({
                "op": "agent_call",
                "input": {
                    "call": {
                        "method": "read_production_skill",
                        "params": {"skill_id": "evaluation"}
                    }
                }
            })
        );
        let decoded: BridgeRequest =
            serde_json::from_value(encoded.clone()).expect("decode request");
        assert_eq!(
            serde_json::to_value(decoded).expect("re-encode request"),
            encoded
        );
    }

    #[cfg(unix)]
    #[test]
    fn bridge_agent_call_matches_shared_catalog_sessions_and_safe_execution() {
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(Uuid::from_u128(1)),
                48_000,
                TempoMap::constant(48_000, 120.0).expect("tempo map"),
                TimeSignature::new(4, 4).expect("meter"),
            )
            .expect("project metadata"),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .expect("empty project");
        let engine = EngineService::new(CommandBus::new(project), HashMap::new(), 32)
            .expect("engine service");
        let (thread, runtime) =
            float_engine::EngineServiceThread::spawn(engine).expect("service thread");
        drop(runtime);
        let service = Arc::new(thread);
        let drafts = DraftStore::default();
        let temp = tempfile::tempdir().expect("temporary project directory");
        let server = BridgeServer::start(temp.path(), Arc::clone(&service), drafts.clone(), None)
            .expect("resident bridge");
        let bridge = BridgeClient::discover(temp.path())
            .expect("discover bridge")
            .expect("bridge present");
        let local = ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "parity-local",
            PermissionLevel::ExecuteSafe,
            None,
            drafts,
        );

        assert_eq!(
            serde_json::to_value(bridge.get_agent_tools().unwrap()).unwrap(),
            serde_json::to_value(crate::agent_tool_descriptions()).unwrap()
        );
        for (method, params) in [
            ("get_agent_tools", serde_json::json!({})),
            ("list_production_skills", serde_json::json!({})),
            (
                "read_production_skill",
                serde_json::json!({"skill_id": "evaluation"}),
            ),
        ] {
            assert_eq!(
                bridge.agent_call(method, params.clone()).unwrap(),
                local.agent_call(method, params).unwrap(),
                "bridge parity for {method}"
            );
        }

        let created = bridge
            .agent_call(
                "create_production_session",
                serde_json::json!({"goal": "Arrange a short instrumental", "constraints": ["Keep the hook"]}),
            )
            .expect("create session through bridge");
        let session_id = created["session_id"].as_str().expect("session id");
        assert_eq!(
            bridge
                .agent_call(
                    "get_production_session",
                    serde_json::json!({"session_id": session_id}),
                )
                .unwrap(),
            created
        );
        assert_eq!(
            local
                .agent_call(
                    "get_production_session",
                    serde_json::json!({"session_id": session_id}),
                )
                .unwrap(),
            created,
            "production session state is shared between local and bridge access"
        );
        let current = bridge
            .agent_call("get_project_overview", serde_json::json!({}))
            .unwrap();
        let expected_revision = current["revision"].as_u64().expect("revision");
        let track_id = TrackId::from_uuid(Uuid::from_u128(9));
        let batch = Batch::new(
            "Add bass track",
            vec![Command::AddTrack(AddTrack {
                id: track_id,
                name: "Bass".to_owned(),
                kind: TrackKind::Midi,
            })],
        );
        bridge
            .agent_call(
                "execute_commands",
                serde_json::json!({"batch": batch, "expected_revision": expected_revision}),
            )
            .expect("safe edit commits through resident bridge");
        assert_eq!(local.get_project_overview().unwrap().tracks.len(), 1);
        assert_eq!(
            local.get_project_overview().unwrap().tracks[0].track_id,
            track_id
        );
        let committed = bridge
            .agent_call("get_project_overview", serde_json::json!({}))
            .unwrap();
        let branch = bridge
            .agent_call(
                "create_work_branch",
                serde_json::json!({
                    "session_id": session_id,
                    "base_revision": committed["revision"]
                }),
            )
            .expect("create isolated work branch");
        let branch_id = branch["branch_id"].as_str().expect("branch id");
        assert_eq!(
            bridge
                .agent_call(
                    "get_work_branch",
                    serde_json::json!({"branch_id": branch_id})
                )
                .unwrap(),
            branch
        );
        assert_eq!(
            local
                .agent_call(
                    "get_work_branch",
                    serde_json::json!({"branch_id": branch_id})
                )
                .unwrap(),
            branch,
            "work branch state is shared between local and bridge access"
        );

        drop(server);
        service.shutdown_shared().expect("shutdown service");
    }
}
