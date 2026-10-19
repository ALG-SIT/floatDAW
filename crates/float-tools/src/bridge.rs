//! Local Phase 0 bridge between MCP stdio and the resident desktop Tool API.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{Batch, CommandKind, IntentScope, PermissionLevel, TrackId};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    AgentCall, AgentToolDescription, AnalysisTarget, AnalyzeAudioResult, Capabilities,
    CommandSchemaResult, CommitView, ComparePreviewResult, DraftStore, ExplainResult,
    FxChainProposal, FxProposalContext, FxProposalResult, HistoryResult, IntentVectorEstimate,
    ParameterMetadata, PartnerMetrics, PreviewResult, ProjectOverview, ProjectPersistence,
    ProposalResult, RejectDraftResult, SampleRange, SemanticDiversifyResult, SemanticSearchResult,
    ToolApi, ToolApiBackend, ToolError, ToolErrorCode, ToolResult, TrackDetail, TransportStateView,
};
use float_dsp::AnalysisKind;

const BRIDGE_DIR: &str = ".floatdaw";
const DISCOVERY_FILE: &str = "bridge.json";
const MAX_BRIDGE_LINE_BYTES: usize = 1024 * 1024;
const MAX_BRIDGE_CLIENTS: usize = 32;

// The wire protocol (envelope, request, reply, dispatch) is shared. Each transport only moves
// newline-delimited JSON lines: Unix domain sockets on Unix, named pipes on Windows.
#[cfg(unix)]
#[path = "bridge/unix_transport.rs"]
mod transport;
#[cfg(windows)]
#[path = "bridge/windows_transport.rs"]
mod transport;

/// On-disk discovery data for one running desktop project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeDiscovery {
    /// Absolute Unix socket path, or the `\\.\pipe\...` named-pipe name on Windows.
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
}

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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BridgeReply {
    result: Option<Value>,
    error: Option<ToolError>,
}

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
    discovery: BridgeDiscovery,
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
        // A discovery file outlives a crashed desktop process; only a reachable endpoint counts.
        if !transport::endpoint_is_live(&discovery.socket_path) {
            return Ok(None);
        }
        Ok(Some(Self {
            discovery,
            session_id: Uuid::new_v4().to_string(),
        }))
    }

    fn call<T: DeserializeOwned>(&self, request: BridgeRequest) -> ToolResult<T> {
        use std::io::{BufRead, BufReader, Write};

        let mut stream = transport::connect(&self.discovery.socket_path).map_err(|error| {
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

/// Everything a transport needs to answer bridge requests.
#[derive(Clone)]
struct BridgeContext {
    token: String,
    service: Arc<float_engine::EngineServiceThread>,
    drafts: DraftStore,
    persistence: Option<ProjectPersistence>,
}

impl BridgeContext {
    /// Turns one request line read by a transport into the reply to send.
    ///
    /// Returns `None` when the peer closed without sending anything (a liveness probe).
    fn reply_for_line(&self, read: std::io::Result<usize>, line: &str) -> Option<BridgeReply> {
        Some(match read {
            Ok(0) => return None,
            Ok(bytes) if bytes > MAX_BRIDGE_LINE_BYTES || !line.ends_with('\n') => {
                BridgeReply::error(protocol_tool_error(
                    "bridge request exceeds the line limit or timed out".to_owned(),
                ))
            }
            Ok(_) => match serde_json::from_str::<BridgeEnvelope>(line) {
                Ok(envelope) if envelope.token == self.token => {
                    let api = ToolApi::new_with_draft_store(
                        Arc::clone(&self.service),
                        envelope.session_id,
                        PermissionLevel::ExecuteSafe,
                        self.persistence.clone(),
                        self.drafts.clone(),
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
        })
    }
}

/// Resident local bridge server and discovery-file lifetime guard.
pub struct BridgeServer {
    discovery_path: PathBuf,
    // Dropped after `Drop::drop` has withdrawn the discovery file.
    _transport: transport::Server,
}

impl BridgeServer {
    /// Starts a project-local discovery endpoint backed by the resident Service thread.
    pub fn start(
        project_dir: impl AsRef<Path>,
        service: Arc<float_engine::EngineServiceThread>,
        drafts: DraftStore,
        persistence: Option<ProjectPersistence>,
    ) -> Result<Self, BridgeError> {
        use std::io::Write;

        let project_dir = project_dir.as_ref();
        let bridge_dir = project_dir.join(BRIDGE_DIR);
        std::fs::create_dir_all(&bridge_dir).map_err(|source| BridgeError::Io {
            operation: "create bridge directory",
            path: bridge_dir.clone(),
            source,
        })?;

        let token = Uuid::new_v4().to_string();
        let (transport, endpoint) = transport::serve(BridgeContext {
            token: token.clone(),
            service,
            drafts,
            persistence,
        })?;
        let discovery = BridgeDiscovery {
            socket_path: endpoint,
            token,
            pid: std::process::id(),
        };
        let discovery_path = discovery_path(project_dir);
        let discovery_tmp = bridge_dir.join(format!("bridge-{}.tmp", Uuid::new_v4()));
        let publish = || -> Result<(), BridgeError> {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).truncate(true).write(true);
            // Only the owner may read the bearer token. Windows relies on the project
            // directory's inherited ACL, which is the user's profile for normal projects.
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut discovery_file =
                options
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
            drop(discovery_file);
            std::fs::rename(&discovery_tmp, &discovery_path).map_err(|source| BridgeError::Io {
                operation: "publish bridge discovery",
                path: discovery_path.clone(),
                source,
            })
        };
        if let Err(error) = publish() {
            let _ = std::fs::remove_file(&discovery_tmp);
            // Dropping `transport` stops the listener and removes its endpoint.
            return Err(error);
        }

        Ok(Self {
            discovery_path,
            _transport: transport,
        })
    }
}

impl Drop for BridgeServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.discovery_path);
    }
}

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
    use std::io::{BufRead, BufReader, Write};

    fn empty_service() -> Arc<float_engine::EngineServiceThread> {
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
        Arc::new(thread)
    }

    /// Sends raw bytes to the bridge and returns the reply line, as an untrusted peer would.
    fn raw_exchange(endpoint: &Path, payload: &[u8]) -> BridgeReply {
        let mut stream = transport::connect(endpoint).expect("connect to bridge");
        if let Err(error) = stream.write_all(payload).and_then(|()| stream.flush()) {
            // The peer can reject an oversized frame before the sender finishes writing it.
            // Still read and validate its structured rejection below; all other send failures
            // remain failures, including short/valid requests that lose their connection.
            assert!(
                payload.len() > MAX_BRIDGE_LINE_BYTES
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ),
                "send request: {error}"
            );
        }
        let mut line = String::new();
        BufReader::new(stream)
            .read_line(&mut line)
            .expect("read reply");
        serde_json::from_str(&line).expect("reply is a bridge reply")
    }

    fn running_bridge() -> (
        tempfile::TempDir,
        Arc<float_engine::EngineServiceThread>,
        BridgeServer,
        BridgeDiscovery,
    ) {
        let service = empty_service();
        let temp = tempfile::tempdir().expect("temporary project directory");
        let server = BridgeServer::start(
            temp.path(),
            Arc::clone(&service),
            DraftStore::default(),
            None,
        )
        .expect("resident bridge");
        let discovery: BridgeDiscovery = serde_json::from_slice(
            &std::fs::read(discovery_path(temp.path())).expect("discovery file"),
        )
        .expect("discovery json");
        (temp, service, server, discovery)
    }

    #[test]
    fn discovery_without_a_live_endpoint_is_ignored() {
        let temp = tempfile::tempdir().expect("temporary project directory");
        let missing = if cfg!(windows) {
            PathBuf::from(format!(r"\\.\pipe\float-daw-missing-{}", Uuid::new_v4()))
        } else {
            temp.path().join("missing.sock")
        };
        std::fs::create_dir_all(temp.path().join(BRIDGE_DIR)).expect("bridge directory");
        std::fs::write(
            discovery_path(temp.path()),
            serde_json::to_vec(&BridgeDiscovery {
                socket_path: missing,
                token: "stale".to_owned(),
                pid: 1,
            })
            .expect("discovery json"),
        )
        .expect("write stale discovery");
        assert!(
            BridgeClient::discover(temp.path())
                .expect("a stale file is not an error")
                .is_none()
        );
    }

    #[test]
    fn bridge_accepts_a_request_split_across_writes() {
        let (temp, service, server, discovery) = running_bridge();
        let mut payload = serde_json::to_vec(&BridgeEnvelope {
            token: discovery.token,
            session_id: "fragmented-client".to_owned(),
            request: BridgeRequest::GetCapabilities,
        })
        .expect("envelope");
        payload.push(b'\n');
        let mut stream = transport::connect(&discovery.socket_path).expect("connect");
        stream.write_all(&payload[..5]).expect("first fragment");
        // Leave the connection without a complete line while the accept worker starts reading.
        std::thread::sleep(std::time::Duration::from_millis(100));
        stream.write_all(&payload[5..]).expect("second fragment");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).expect("reply");
        let reply: BridgeReply = serde_json::from_str(&line).expect("structured reply");
        assert!(
            reply.error.is_none(),
            "fragmented request must remain valid"
        );
        assert!(reply.result.is_some());
        drop(server);
        service.shutdown_shared().expect("shutdown");
        drop(temp);
    }

    #[test]
    fn bridge_rejects_a_wrong_token_and_oversized_requests() {
        let (temp, service, server, discovery) = running_bridge();

        let mut forged = serde_json::to_vec(&BridgeEnvelope {
            token: "not-the-token".to_owned(),
            session_id: "attacker".to_owned(),
            request: BridgeRequest::GetCapabilities,
        })
        .expect("envelope");
        forged.push(b'\n');
        let reply = raw_exchange(&discovery.socket_path, &forged);
        assert!(reply.result.is_none());
        assert_eq!(
            reply.error.expect("token rejection").code(),
            ToolErrorCode::PermissionDenied
        );

        // A request that never ends its line is cut off at the limit instead of buffered forever.
        let oversized = vec![b'x'; MAX_BRIDGE_LINE_BYTES + 1];
        let reply = raw_exchange(&discovery.socket_path, &oversized);
        assert!(reply.result.is_none());
        let rejection = reply.error.expect("line limit");
        assert!(
            rejection
                .details()
                .values()
                .any(|detail| detail.to_string().contains("line limit")),
            "oversized request must name the line limit: {rejection:?}"
        );

        // The bridge keeps serving valid clients after rejecting bad ones.
        let bridge = BridgeClient::discover(temp.path())
            .expect("discover bridge")
            .expect("bridge present");
        assert!(bridge.get_capabilities().is_ok());

        drop(server);
        service.shutdown_shared().expect("shutdown service");
    }

    #[test]
    fn dropping_the_server_withdraws_discovery_and_stops_serving() {
        let (temp, service, server, discovery) = running_bridge();
        assert!(
            BridgeClient::discover(temp.path())
                .expect("discover bridge")
                .is_some()
        );
        drop(server);
        assert!(!discovery_path(temp.path()).exists());
        assert!(!transport::endpoint_is_live(&discovery.socket_path));
        service.shutdown_shared().expect("shutdown service");
    }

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

    #[test]
    fn bridge_agent_call_matches_shared_catalog_sessions_and_safe_execution() {
        let service = empty_service();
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
