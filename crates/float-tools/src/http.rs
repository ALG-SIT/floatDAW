//! Authenticated loopback-only MCP Streamable HTTP transport.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{Response, StatusCode, header},
    middleware::{self, Next},
};
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::{FloatMcpServer, ToolApiBackend};

/// Launch-scoped secret and connection-token issuer.
#[derive(Clone, Debug)]
pub struct HttpAuthRegistry {
    launch_secret: String,
    issued_tokens: Arc<Mutex<HashMap<String, HttpGrant>>>,
}

impl Default for HttpAuthRegistry {
    fn default() -> Self {
        Self {
            launch_secret: Uuid::new_v4().to_string(),
            issued_tokens: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// One approved loopback HTTP client grant.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HttpGrant {
    /// Stable revocation identifier safe to expose to the trusted desktop UI.
    pub id: String,
    /// User-visible client label supplied during approval.
    pub label: String,
}

impl HttpAuthRegistry {
    /// Returns the launch secret for trusted Core-to-Core token issuance only.
    pub fn launch_secret(&self) -> &str {
        &self.launch_secret
    }

    /// Issues one unguessable connection token after trusted UI approval.
    pub fn issue_connection_token(&self) -> String {
        self.issue_named_connection_token("Local MCP client").1
    }

    /// Issues one named grant and returns its public descriptor and bearer token.
    pub fn issue_named_connection_token(&self, label: impl Into<String>) -> (HttpGrant, String) {
        let grant = HttpGrant {
            id: Uuid::new_v4().to_string(),
            label: label.into(),
        };
        let token = format!("{}.{}", self.launch_secret, Uuid::new_v4());
        self.issued_tokens
            .lock()
            .expect("HTTP auth registry mutex is not poisoned")
            .insert(token.clone(), grant.clone());
        (grant, token)
    }

    /// Validates that a token belongs to this launch and one issued connection.
    pub fn validates(&self, token: &str) -> bool {
        self.issued_tokens
            .lock()
            .is_ok_and(|tokens| tokens.contains_key(token))
    }

    /// Revokes a connection token on disconnect or explicit user action.
    pub fn revoke(&self, token: &str) -> bool {
        self.issued_tokens
            .lock()
            .is_ok_and(|mut tokens| tokens.remove(token).is_some())
    }

    /// Lists active grants without exposing bearer tokens.
    pub fn grants(&self) -> Vec<HttpGrant> {
        let mut grants = self
            .issued_tokens
            .lock()
            .map(|tokens| tokens.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        grants.sort_by(|left, right| left.id.cmp(&right.id));
        grants
    }

    /// Revokes one grant by its public desktop identifier.
    pub fn revoke_grant(&self, grant_id: &str) -> bool {
        self.issued_tokens.lock().is_ok_and(|mut tokens| {
            let token = tokens
                .iter()
                .find_map(|(token, grant)| (grant.id == grant_id).then(|| token.clone()));
            token.is_some_and(|token| tokens.remove(&token).is_some())
        })
    }
}

/// Lifetime handle for one loopback MCP HTTP server.
pub struct StreamableHttpHandle {
    /// Bound loopback address.
    pub address: SocketAddr,
    cancellation: tokio_util::sync::CancellationToken,
    join: JoinHandle<std::io::Result<()>>,
}

impl StreamableHttpHandle {
    /// Stops accepting requests and waits for active sessions to end.
    pub async fn shutdown(self) -> std::io::Result<()> {
        self.cancellation.cancel();
        self.join
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?
    }
}

/// Starts MCP Streamable HTTP on `127.0.0.1` with mandatory bearer
/// authentication, protocol-header validation, host validation, and Origin checks.
pub async fn serve_streamable_http(
    api: Arc<dyn ToolApiBackend>,
    auth: HttpAuthRegistry,
    allowed_origins: Vec<String>,
) -> std::io::Result<StreamableHttpHandle> {
    let cancellation = tokio_util::sync::CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(["127.0.0.1", "localhost"])
        .with_allowed_origins(allowed_origins)
        .with_cancellation_token(cancellation.clone());
    let manager = Arc::new(LocalSessionManager::default());
    let service = StreamableHttpService::new(
        move || Ok(FloatMcpServer::new(Arc::clone(&api))),
        manager,
        config,
    );
    let app = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(auth, require_bearer));
    let listener =
        tokio::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).await?;
    let address = listener.local_addr()?;
    let server_cancellation = cancellation.clone();
    let join = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(server_cancellation.cancelled_owned())
            .await
            .map_err(std::io::Error::other)
    });
    Ok(StreamableHttpHandle {
        address,
        cancellation,
        join,
    })
}

async fn require_bearer(
    State(auth): State<HttpAuthRegistry>,
    request: Request,
    next: Next,
) -> Response<Body> {
    let authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| auth.validates(token));
    if !authorized {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("missing or invalid Float DAW connection token"))
            .expect("static response is valid");
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    use float_core::{
        CommandBus, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, TempoMap,
        TimeSignature,
    };
    use float_engine::{EngineService, EngineServiceThread};
    use serde_json::json;

    #[test]
    fn launch_and_connection_tokens_are_both_required() {
        let first = HttpAuthRegistry::default();
        let second = HttpAuthRegistry::default();
        let token = first.issue_connection_token();
        assert!(first.validates(&token));
        assert!(!second.validates(&token));
        assert!(!first.validates(first.launch_secret()));
        assert!(!first.validates(""));
        assert!(!first.validates(&format!("{}.{}", first.launch_secret(), Uuid::new_v4())));
        assert!(first.revoke(&token));
        assert!(!first.validates(&token));
    }

    #[tokio::test]
    async fn real_http_client_approval_reconnect_revoke_and_origin_rejection() {
        let sample_rate = 48_000;
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(Uuid::from_u128(1)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let service = EngineService::new(CommandBus::new(project), HashMap::new(), 32).unwrap();
        let (service, rt) = EngineServiceThread::spawn(service).unwrap();
        drop(rt);
        let service = Arc::new(service);
        let api: Arc<dyn ToolApiBackend> = Arc::new(crate::ToolApi::new(
            Arc::clone(&service),
            "http-e2e",
            PermissionLevel::ProposeOnly,
            None,
        ));
        let auth = HttpAuthRegistry::default();
        let (grant, token) = auth.issue_named_connection_token("E2E client");
        let handle =
            match serve_streamable_http(api, auth.clone(), vec!["http://127.0.0.1".to_owned()])
                .await
            {
                Ok(handle) => handle,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    eprintln!("skipping real HTTP test: loopback bind is not permitted");
                    return;
                }
                Err(error) => panic!("failed to start HTTP test server: {error}"),
            };
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "float-http-e2e", "version": "1"}
            }
        });
        let approved = send_http_request(
            handle.address,
            "http://127.0.0.1",
            &token,
            &initialize.to_string(),
        )
        .await;
        assert_ne!(approved, 401);
        let reconnect = send_http_request(
            handle.address,
            "http://127.0.0.1",
            &token,
            &initialize.to_string(),
        )
        .await;
        assert_ne!(reconnect, 401);
        let rejected_origin = send_http_request(
            handle.address,
            "https://attacker.invalid",
            &token,
            &initialize.to_string(),
        )
        .await;
        assert!((400..500).contains(&rejected_origin));
        assert!(auth.revoke_grant(&grant.id));
        let revoked = send_http_request(
            handle.address,
            "http://127.0.0.1",
            &token,
            &initialize.to_string(),
        )
        .await;
        assert_eq!(revoked, 401);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle.shutdown()).await;
        drop(service);
    }

    async fn send_http_request_full(
        address: SocketAddr,
        origin: &str,
        token: &str,
        session_id: Option<&str>,
        body: &str,
    ) -> (u16, String, Option<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let session_header = session_id
            .map(|id| format!("Mcp-Session-Id: {id}\r\n"))
            .unwrap_or_default();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\n{session_header}Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            address.port(),
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let mut buf = [0_u8; 4096];
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(2), stream.read(&mut buf))
                .await
            {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => response.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let response_str = String::from_utf8_lossy(&response).into_owned();
        let (headers, raw_body) = response_str
            .split_once("\r\n\r\n")
            .unwrap_or((&response_str, ""));
        let status = headers
            .lines()
            .next()
            .and_then(|line| line.split_ascii_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .unwrap_or(500);
        let response_session_id = headers.lines().find_map(|line| {
            line.split_once(':').and_then(|(name, value)| {
                name.eq_ignore_ascii_case("mcp-session-id")
                    .then(|| value.trim().to_owned())
            })
        });
        let decoded_body = if headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"))
        {
            decode_chunked_body(raw_body)
        } else {
            raw_body.to_owned()
        };
        let body_content = if headers
            .lines()
            .any(|line| line.eq_ignore_ascii_case("content-type: text/event-stream"))
        {
            decoded_body
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .unwrap_or_default()
                .to_owned()
        } else {
            decoded_body
        };

        (status, body_content, response_session_id)
    }

    fn decode_chunked_body(mut body: &str) -> String {
        let mut decoded = String::new();
        while let Some((size_line, rest)) = body.split_once("\r\n") {
            let size_text = size_line.split(';').next().unwrap_or(size_line);
            let Ok(size) = usize::from_str_radix(size_text.trim(), 16) else {
                break;
            };
            if size == 0 || rest.len() < size {
                break;
            }
            decoded.push_str(&rest[..size]);
            body = rest.get(size + 2..).unwrap_or_default();
        }
        decoded
    }

    #[tokio::test]
    async fn test_propose_only_http_limits_and_trusted_ui_adoption_flow() {
        use crate::DraftStore;
        use float_core::{CommandBus, MixerState, TempoMap, TimeSignature};
        use float_engine::{EngineService, EngineServiceThread};

        let sample_rate = 48_000;
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(Uuid::from_u128(1)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let service = EngineService::new(CommandBus::new(project), HashMap::new(), 32).unwrap();
        let (service, rt) = EngineServiceThread::spawn(service).unwrap();
        drop(rt);
        let service = Arc::new(service);
        let drafts = DraftStore::default();

        // 1. ProposeOnly HTTP ToolApi (Mcp)
        let http_api = Arc::new(
            crate::ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "http-test-mcp",
                PermissionLevel::ProposeOnly,
                None,
                drafts.clone(),
            )
            .with_action_source(float_core::ActionSource::Mcp),
        );

        // 2. Trusted UI ToolApi (Ai)
        let trusted_ui_api = Arc::new(
            crate::ToolApi::new_with_draft_store(
                Arc::clone(&service),
                "desktop-ui",
                PermissionLevel::ExecuteSafe,
                None,
                drafts.clone(),
            )
            .with_action_source(float_core::ActionSource::Ai),
        );

        let auth = HttpAuthRegistry::default();
        let (_grant, token) = auth.issue_named_connection_token("HTTP client");

        let handle = match serve_streamable_http(
            http_api,
            auth.clone(),
            vec!["http://127.0.0.1".to_owned()],
        )
        .await
        {
            Ok(handle) => handle,
            Err(_) => return,
        };

        // Initialize session
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test-client", "version": "1"}
            }
        });
        let (init_status, _, session_id) = send_http_request_full(
            handle.address,
            "http://127.0.0.1",
            &token,
            None,
            &initialize.to_string(),
        )
        .await;
        assert_eq!(init_status, 200);
        let session_id = session_id.expect("initialize must return an MCP session ID");

        // a) execute_commands must fail with permission_denied
        let track_id = Uuid::from_u128(200);
        let execute_payload = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "execute_commands",
                "arguments": {
                    "batch": {
                        "label": "Execute Test Track",
                        "commands": [{
                            "kind": "add_track",
                            "payload": {
                                "id": track_id,
                                "kind": "audio",
                                "name": "HTTP Track"
                            }
                        }]
                    }
                }
            }
        });
        let (_, exec_body, _) = send_http_request_full(
            handle.address,
            "http://127.0.0.1",
            &token,
            Some(&session_id),
            &execute_payload.to_string(),
        )
        .await;
        let exec_resp: serde_json::Value = serde_json::from_str(&exec_body).unwrap();
        assert_eq!(exec_resp["result"]["structuredContent"]["ok"], json!(false));
        assert_eq!(
            exec_resp["result"]["structuredContent"]["error"]["code"],
            json!("permission_denied")
        );

        // b) adopt_draft must fail with permission_denied
        let adopt_payload = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "adopt_draft",
                "arguments": {
                    "draft_id": Uuid::from_u128(999)
                }
            }
        });
        let (_, adopt_body, _) = send_http_request_full(
            handle.address,
            "http://127.0.0.1",
            &token,
            Some(&session_id),
            &adopt_payload.to_string(),
        )
        .await;
        let adopt_resp: serde_json::Value = serde_json::from_str(&adopt_body).unwrap();
        assert_eq!(
            adopt_resp["result"]["structuredContent"]["ok"],
            json!(false)
        );
        assert_eq!(
            adopt_resp["result"]["structuredContent"]["error"]["code"],
            json!("permission_denied")
        );

        // c) propose_commands must succeed and output draft
        let propose_payload = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "propose_commands",
                "arguments": {
                    "batch": {
                        "label": "HTTP Propose Track",
                        "commands": [{
                            "kind": "add_track",
                            "payload": {
                                "id": track_id,
                                "kind": "audio",
                                "name": "HTTP Track"
                            }
                        }]
                    }
                }
            }
        });
        let (_, prop_body, _) = send_http_request_full(
            handle.address,
            "http://127.0.0.1",
            &token,
            Some(&session_id),
            &propose_payload.to_string(),
        )
        .await;
        let prop_resp: serde_json::Value = serde_json::from_str(&prop_body).unwrap();
        assert_eq!(prop_resp["result"]["structuredContent"]["ok"], json!(true));

        let draft_id_str = prop_resp["result"]["structuredContent"]["result"]["draft_id"]
            .as_str()
            .unwrap();
        let draft_id = Uuid::parse_str(draft_id_str).unwrap();

        // Shared drafts check
        assert!(
            drafts
                .list()
                .unwrap()
                .iter()
                .any(|d| d.draft_id == draft_id)
        );

        // d) Adopt draft from trusted facade
        let commit_res = trusted_ui_api
            .adopt_draft_from_trusted_ui(draft_id, false)
            .unwrap();
        assert_eq!(commit_res.revision, 1);
        assert_eq!(service.snapshot().unwrap().project().tracks().len(), 1);

        // e) Undo restores state
        let denied = service.undo(
            float_core::CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 100),
            true,
        );
        assert!(matches!(
            denied,
            Err(float_engine::EngineServiceThreadError::Service(
                float_engine::EngineServiceError::Command(
                    float_core::CommandError::DestructiveNotAllowed
                )
            ))
        ));
        assert_eq!(service.snapshot().unwrap().revision().get(), 1);
        assert_eq!(service.snapshot().unwrap().project().tracks().len(), 1);
        let undo_res = service
            .undo(
                float_core::CommandPolicy::for_level(
                    PermissionLevel::ExecuteDestructiveRequiresConfirm,
                    100,
                ),
                true,
            )
            .unwrap();
        assert_eq!(undo_res.revision().get(), 2);
        assert!(service.snapshot().unwrap().project().tracks().is_empty());

        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle.shutdown()).await;
        drop(service);
    }

    async fn send_http_request(address: SocketAddr, origin: &str, token: &str, body: &str) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: {origin}\r\nAuthorization: Bearer {token}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            address.port(),
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = [0_u8; 4_096];
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            stream.read(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        let status_line = String::from_utf8_lossy(&response[..read]);
        status_line
            .lines()
            .next()
            .and_then(|line| line.split_ascii_whitespace().nth(1))
            .and_then(|status| status.parse().ok())
            .unwrap()
    }
}
