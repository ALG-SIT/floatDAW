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
