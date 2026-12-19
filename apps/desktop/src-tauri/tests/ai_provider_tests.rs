//! Integration tests for AI provider implementation.

use float_desktop::ai_provider::{
    AiChatRole, AiProvider, AiProviderKind, AiRequestRegistry, GenerationControl,
    GenerationUseCase, RealAiProvider, ReasoningMode, validate_endpoint,
};
use float_desktop::ai_tools::{
    HarnessMessage, ToolCall, ToolChatRequest, ToolSpec, ToolStreamCallback, ToolStreamDelta,
};
use float_desktop::secrets::{RedactedSecret, SecretStore, SessionSecretStore};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// A helper mock server running on an ephemeral loopback port.
struct MockServer {
    port: u16,
    handle: Option<thread::JoinHandle<()>>,
}

#[test]
fn lm_studio_generation_control_disables_reasoning_and_bounds_by_use_case() {
    let conversation =
        GenerationControl::for_provider(&AiProviderKind::LmStudio, GenerationUseCase::Conversation)
            .unwrap();
    assert_eq!(conversation.reasoning, ReasoningMode::Off);
    assert_eq!(conversation.max_output_tokens, 2_048);

    let planner =
        GenerationControl::for_provider(&AiProviderKind::LmStudio, GenerationUseCase::ToolPlanner)
            .unwrap();
    assert_eq!(planner.reasoning, ReasoningMode::Off);
    assert_eq!(planner.max_output_tokens, 8_192);
    assert!(
        GenerationControl::for_provider(&AiProviderKind::Ollama, GenerationUseCase::Conversation)
            .is_none()
    );
    assert!(
        GenerationControl::for_provider(&AiProviderKind::Gemini, GenerationUseCase::ToolPlanner)
            .is_none()
    );
}

#[tokio::test]
async fn lm_studio_sends_qwen_non_thinking_sampling_controls() {
    let server = MockServer::start(|request| {
        assert!(request.contains("/v1/responses"));
        assert!(request.contains("\"max_output_tokens\":2048"));
        assert!(request.contains("\"reasoning\":{\"effort\":\"none\"}"));
        assert!(request.contains("\"temperature\":0.7"));
        assert!(request.contains("\"top_p\":0.8"));
        assert!(request.contains("\"top_k\":20"));
        assert!(request.contains("\"min_p\":0.0"));
        assert!(request.contains("\"presence_penalty\":1.5"));
        assert!(request.contains("\"repeat_penalty\":1.0"));
        let body = r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"direct answer"}]}],"usage":{"input_tokens":3,"output_tokens":2,"output_tokens_details":{"reasoning_tokens":0}}}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let response = RealAiProvider
        .chat(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "qwen/qwen3.6-35b-a3b",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "answer directly".to_string(),
            }],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(response.text, "direct answer");
    let telemetry = response.telemetry.expect("LM Studio usage telemetry");
    assert_eq!(telemetry.input_tokens, Some(3));
    assert_eq!(telemetry.output_tokens, Some(2));
    assert_eq!(telemetry.reasoning_tokens, Some(0));
    assert_eq!(telemetry.reasoning_mode, Some(ReasoningMode::Off));
    assert_eq!(telemetry.max_output_tokens, Some(2_048));
    assert!(telemetry.cap_applied);
}

#[tokio::test]
async fn ollama_request_does_not_receive_lm_studio_extensions() {
    let server = MockServer::start(|request| {
        assert!(!request.contains("chat_template_kwargs"));
        assert!(!request.contains("\"top_k\""));
        assert!(!request.contains("\"max_tokens\""));
        let body = r#"{"choices":[{"message":{"content":"ollama answer"}}]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let response = RealAiProvider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "qwen3.6",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "answer".to_string(),
            }],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(response.text, "ollama answer");
}

#[tokio::test]
async fn streams_only_natural_language_deltas() {
    let server = MockServer::start(|request| {
        assert!(request.contains("/v1/responses"));
        assert!(request.contains("\"reasoning\":{\"effort\":\"none\"}"));
        let body = r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"Hello from Float"}]}]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });
    let received = Arc::new(Mutex::new(String::new()));
    let callback_received = Arc::clone(&received);

    let response = RealAiProvider
        .chat(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "local-model",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "hello".to_string(),
            }],
            None,
            None,
            Some(Arc::new(move |delta| {
                callback_received.lock().unwrap().push_str(&delta)
            })),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(response.text, "Hello from Float");
    assert_eq!(&*received.lock().unwrap(), "Hello from Float");
    assert!(response.proposed_batch.is_none());
}

#[tokio::test]
async fn gemini_streams_only_natural_language_deltas() {
    let server = MockServer::start(|request| {
        assert!(request.contains(":streamGenerateContent?alt=sse"));
        let body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hello \"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"from Gemini\"}]}}]}\n\n",
        );
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });
    let received = Arc::new(Mutex::new(String::new()));
    let callback_received = Arc::clone(&received);

    let response = RealAiProvider
        .chat(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            &[AiChatRole {
                role: "user".to_owned(),
                content: "hello".to_owned(),
            }],
            None,
            None,
            Some(Arc::new(move |delta| {
                callback_received.lock().unwrap().push_str(&delta)
            })),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(response.text, "Hello from Gemini");
    assert_eq!(&*received.lock().unwrap(), "Hello from Gemini");
    assert!(response.proposed_batch.is_none());
}

#[tokio::test]
async fn gemini_3_signature_parts_and_thoughts_are_not_answer_text() {
    let server = MockServer::start(|_request| {
        let body = serde_json::json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        {"text": "internal plan", "thought": true},
                        {
                            "functionCall": {"name": "propose_commands", "args": {"commands": []}},
                            "thoughtSignature": "c2lnbmF0dXJl"
                        },
                        {"text": "Done.", "thoughtSignature": "c2lnbmF0dXJl"},
                        {"thoughtSignature": "c2lnbmF0dXJl"}
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 12,
                "candidatesTokenCount": 5,
                "thoughtsTokenCount": 30,
                "totalTokenCount": 47
            }
        });
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let response = RealAiProvider
        .chat(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-3.8-flash",
            None,
            &[AiChatRole {
                role: "user".to_owned(),
                content: "set tempo".to_owned(),
            }],
            None,
            Some(serde_json::json!({"type": "object"})),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(response.text, "Done.");
    assert_eq!(
        response.proposed_batch,
        Some(serde_json::json!({"commands": []}))
    );
    let telemetry = response.telemetry.unwrap();
    assert_eq!(telemetry.input_tokens, Some(12));
    assert_eq!(telemetry.output_tokens, Some(5));
    assert_eq!(telemetry.reasoning_tokens, Some(30));
}

#[tokio::test]
async fn gemini_reports_blocked_prompts_and_empty_abnormal_finishes() {
    for (body, expected) in [
        (
            serde_json::json!({"promptFeedback": {"blockReason": "SAFETY"}}),
            "SAFETY",
        ),
        (
            serde_json::json!({"candidates": [{"finishReason": "MALFORMED_FUNCTION_CALL"}]}),
            "MALFORMED_FUNCTION_CALL",
        ),
    ] {
        let server =
            MockServer::start(move |_request| ("HTTP/1.1 200 OK".to_string(), body.to_string()));
        let error = RealAiProvider
            .chat(
                &AiProviderKind::Gemini,
                &server.endpoint(),
                "gemini-3.8-flash",
                None,
                &[AiChatRole {
                    role: "user".to_owned(),
                    content: "hello".to_owned(),
                }],
                None,
                None,
                None,
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[tokio::test]
async fn mock_server_close_contract_does_not_depend_on_fin_timing() {
    // Keeping clones alive withholds FIN until both POSTs complete. Without
    // Connection: close, the pool reuses the first socket and the second stalls.
    let held = Arc::new(Mutex::new(Vec::new()));
    let sockets = Arc::clone(&held);
    let server = MockServer::start_many_after_response(
        2,
        |_| ("HTTP/1.1 200 OK".into(), "{}".into()),
        move |stream| sockets.lock().unwrap().push(stream.try_clone().unwrap()),
    );
    let client = reqwest::Client::builder()
        .http1_only()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    for _ in 0..2 {
        let response = client
            .post(server.endpoint())
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "{}");
    }
    drop(server);
    let sockets = held.lock().unwrap();
    assert_eq!(sockets.len(), 2);
    assert_ne!(
        sockets[0].peer_addr().unwrap(),
        sockets[1].peer_addr().unwrap()
    );
}

#[test]
fn mock_server_propagates_thread_panics_on_drop() {
    let panic = std::panic::catch_unwind(|| {
        let server = MockServer {
            port: 0,
            handle: Some(thread::spawn(|| panic!("fixture assertion failed"))),
        };
        drop(server);
    })
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"fixture assertion failed")
    );
}

#[test]
fn mock_server_rejects_incomplete_or_oversized_requests() {
    use std::io::ErrorKind;
    for (request, expected) in [
        (
            "POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}",
            ErrorKind::UnexpectedEof,
        ),
        (
            "POST / HTTP/1.1\r\nContent-Length: 1048576\r\n\r\n",
            ErrorKind::InvalidData,
        ),
        (
            "POST / HTTP/1.1\r\nContent-Length: nope\r\n\r\n",
            ErrorKind::InvalidData,
        ),
    ] {
        assert_eq!(
            read_mock_request(&mut request.as_bytes())
                .unwrap_err()
                .kind(),
            expected
        );
    }
    let request = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    assert_eq!(read_mock_request(&mut request.as_bytes()).unwrap(), request);
}

// Each read deliberately returns one fragment, independent of TCP coalescing.
#[test]
fn mock_server_reads_fragmented_body_past_the_old_buffer_limit() {
    let body = "あ".repeat(4_000);
    let headers = format!("POST / HTTP/1.1\r\ncOnTeNt-LeNgTh: {}\r\n\r\n", body.len());
    let fragments = [
        headers.as_bytes(),
        &body.as_bytes()[..7],
        &body.as_bytes()[7..],
    ];
    let mut reader = FragmentReader {
        fragments: fragments.into_iter(),
        current: &[],
    };
    assert_eq!(
        read_mock_request(&mut reader).unwrap(),
        format!("{headers}{body}")
    );
}

struct FragmentReader<'a, I> {
    fragments: I,
    current: &'a [u8],
}

impl<'a, I: Iterator<Item = &'a [u8]>> Read for FragmentReader<'a, I> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.current.is_empty() {
            self.current = self.fragments.next().unwrap_or_default();
        }
        self.current.read(buf)
    }
}

fn read_mock_request(reader: &mut impl Read) -> std::io::Result<String> {
    use std::io::{Error, ErrorKind};
    const MAX_REQUEST_BYTES: usize = 1024 * 1024;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut bytes = Vec::new();
    let mut expected_len = None;
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(Error::new(
                ErrorKind::TimedOut,
                "mock request read timed out",
            ));
        }
        let mut buf = [0; 8192];
        let limit = expected_len.unwrap_or(MAX_REQUEST_BYTES) - bytes.len();
        let n = reader.read(&mut buf[..limit.min(8192)])?;
        if n == 0 {
            return Err(Error::new(
                ErrorKind::UnexpectedEof,
                "incomplete mock request",
            ));
        }
        bytes.extend_from_slice(&buf[..n]);
        if expected_len.is_none()
            && let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n")
        {
            let headers = std::str::from_utf8(&bytes[..end])
                .map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
            let mut content_length = 0;
            for line in headers.lines().skip(1) {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("transfer-encoding") {
                        return Err(Error::new(
                            ErrorKind::InvalidData,
                            "chunked mock requests are unsupported",
                        ));
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value
                            .trim()
                            .parse::<usize>()
                            .map_err(|error| Error::new(ErrorKind::InvalidData, error))?;
                    }
                }
            }
            expected_len = Some(
                (end + 4)
                    .checked_add(content_length)
                    .filter(|length| *length <= MAX_REQUEST_BYTES)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "mock request too large"))?,
            );
        }
        if let Some(length) = expected_len
            && bytes.len() >= length
        {
            bytes.truncate(length);
            return String::from_utf8(bytes)
                .map_err(|error| Error::new(ErrorKind::InvalidData, error));
        }
        if bytes.len() == MAX_REQUEST_BYTES {
            return Err(Error::new(ErrorKind::InvalidData, "mock headers too large"));
        }
    }
}

fn accept_mock_connection(listener: &TcpListener) -> std::net::TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                // Accepted sockets inherit O_NONBLOCK on some platforms.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "mock accept timed out"
                );
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("mock accept failed: {error}"),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take()
            && let Err(panic) = handle.join()
            && !thread::panicking()
        {
            std::panic::resume_unwind(panic);
        }
    }
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(String) -> (String, String) + Send + 'static,
    {
        Self::start_many(1, handler)
    }

    fn start_many<F>(request_count: usize, handler: F) -> Self
    where
        F: Fn(String) -> (String, String) + Send + 'static,
    {
        Self::start_many_after_response(request_count, handler, |_| {})
    }

    // Retain a flushed socket in regressions to control FIN observation.
    fn start_many_after_response<F, A>(
        request_count: usize,
        handler: F,
        mut after_response: A,
    ) -> Self
    where
        F: Fn(String) -> (String, String) + Send + 'static,
        A: FnMut(&std::net::TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for _ in 0..request_count {
                let mut stream = accept_mock_connection(&listener);
                let request = read_mock_request(&mut stream).expect("read complete mock request");
                let (status_line, body) = handler(request);
                let response = format!(
                    "{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    status_line,
                    body.len(),
                    body
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write mock response");
                stream.flush().expect("flush mock response");
                after_response(&stream);
            }
        });
        Self {
            port,
            handle: Some(handle),
        }
    }

    fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

#[tokio::test]
async fn test_endpoint_validation() {
    // Plain HTTP is only allowed for loopback
    assert!(validate_endpoint("http://127.0.0.1:11434", false, false, false).is_ok());
    assert!(validate_endpoint("http://localhost:1234", false, false, false).is_ok());
    assert!(validate_endpoint("http://example.com/v1", false, false, false).is_err());

    // Gemini requires HTTPS (except when loopback test bypass flag is true)
    assert!(
        validate_endpoint(
            "https://generativelanguage.googleapis.com",
            true,
            false,
            false
        )
        .is_ok()
    );
    assert!(validate_endpoint("http://example.com/v1", true, false, false).is_err());
    assert!(validate_endpoint("http://127.0.0.1:11434", true, false, false).is_err());
    assert!(validate_endpoint("http://127.0.0.1:11434", true, true, false).is_ok());

    // Loopback validation check
    assert!(validate_endpoint("http://example.com/v1", false, false, true).is_err());
    assert!(validate_endpoint("http://127.0.0.1:11434", false, false, true).is_ok());
    assert!(validate_endpoint("http://127.0.0.9:11434", false, false, true).is_ok());
    assert!(validate_endpoint("http://[::1]:11434", false, false, true).is_ok());
    assert!(validate_endpoint("http://localhost:11434", false, false, true).is_ok());
}

#[tokio::test]
async fn test_endpoint_userinfo_fragment_rejection() {
    // Userinfo should be rejected
    assert!(validate_endpoint("http://user:pass@127.0.0.1:8080", false, false, false).is_err());
    // Fragment should be rejected
    assert!(validate_endpoint("http://127.0.0.1:8080/v1#section", false, false, false).is_err());
    // Invalid scheme should be rejected
    assert!(validate_endpoint("ftp://127.0.0.1:8080", false, false, false).is_err());
}

#[tokio::test]
async fn test_redaction_and_secrets() {
    let secret = RedactedSecret("my-secret-key-123".to_string());
    assert_eq!(format!("{:?}", secret), "[REDACTED]");
    assert_eq!(format!("{}", secret), "[REDACTED]");
    assert_eq!(secret.as_str(), "my-secret-key-123");

    let err_msg = "Failed to connect: key my-secret-key-123 is invalid";
    let sanitized = float_desktop::ai_provider::sanitize_error(err_msg, Some(&secret));
    assert!(!sanitized.contains("my-secret-key-123"));
    assert!(sanitized.contains("[REDACTED]"));
}

#[tokio::test]
async fn test_session_secret_store() {
    let store = SessionSecretStore::new();
    assert!(store.read_secret("gemini").unwrap().is_none());

    store.save_secret("gemini", "my-key").unwrap();
    assert_eq!(store.read_secret("gemini").unwrap().unwrap(), "my-key");

    store.delete_secret("gemini").unwrap();
    assert!(store.read_secret("gemini").unwrap().is_none());
}

#[tokio::test]
async fn test_list_models_openai_success() {
    let server = MockServer::start(|_req| {
        let body = r#"{"data": [{"id": "llama3"}, {"id": "mistral"}]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let provider = RealAiProvider;
    let models = provider
        .list_models(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "llama3");
    assert_eq!(models[1].id, "mistral");
}

#[tokio::test]
async fn test_list_models_excludes_embedding_models_from_chat_picker() {
    let server = MockServer::start(|_req| {
        let body = r#"{"data": [{"id": "qwen3.6-35b-a3b"}, {"id": "text-embedding-nomic-embed-text-v1.5"}, {"id": "bge-reranker-v2"}]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let models = RealAiProvider
        .list_models(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "qwen3.6-35b-a3b");
}

#[tokio::test]
async fn test_list_models_gemini_success() {
    let server = MockServer::start(|_req| {
        let body = r#"{"models": [
            {"name": "models/gemini-3.8-flash", "displayName": "Flash", "supportedGenerationMethods": ["generateContent", "countTokens"]},
            {"name": "models/gemini-3.8-flash-tts", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-3.1-flash-image", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-embedding-2", "supportedGenerationMethods": ["embedContent"]},
            {"name": "models/gemini-3.8-live", "supportedGenerationMethods": ["bidiGenerateContent"]}
        ]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let secret = RedactedSecret("test-key".to_string());
    let provider = RealAiProvider;
    let models = provider
        .list_models(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            Some(&secret),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gemini-3.8-flash");
    assert_eq!(models[0].name, "Flash");
}

#[tokio::test]
async fn test_chat_openai_with_tool_call() {
    let server = MockServer::start(|_req| {
        let body = r#"{
            "choices": [
                {
                    "message": {
                        "content": "Suggested plan details...",
                        "tool_calls": [
                            {
                                "function": {
                                    "name": "propose_commands",
                                    "arguments": "{\"label\": \"AI adjust track volume\", \"commands\": []}"
                                }
                            }
                        ]
                    }
                }
            ]
        }"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "llama3",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "make track 1 quieter".to_string(),
            }],
            None,
            Some(serde_json::json!({})),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert!(res.text.contains("Suggested plan details"));
    let batch = res.proposed_batch.unwrap();
    assert_eq!(
        batch.get("label").unwrap().as_str().unwrap(),
        "AI adjust track volume"
    );
}

#[tokio::test]
async fn test_lm_studio_uses_supported_required_tool_choice() {
    let server = MockServer::start(|req| {
        assert!(req.contains("\"tool_choice\":\"required\""));
        assert!(!req.contains("\"tool_choice\":{\"function\""));
        assert!(req.contains("\"reasoning\":{\"effort\":\"none\"}"));
        let body = r#"{"output":[{"type":"function_call","name":"propose_commands","arguments":"{\"label\":\"LM Studio proposal\",\"commands\":[]}"}],"usage":{"input_tokens":4,"output_tokens":8,"output_tokens_details":{"reasoning_tokens":0}}}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let response = RealAiProvider
        .chat(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "local-model",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "propose a change".to_string(),
            }],
            None,
            Some(serde_json::json!({ "type": "object" })),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert!(response.proposed_batch.is_some());
}

#[tokio::test]
async fn test_chat_gemini_with_tool_call() {
    let server = MockServer::start(|req| {
        // Assert API key was sent via x-goog-api-key header and NOT query parameter
        assert!(req.contains("x-goog-api-key: secret-key-789"));
        assert!(!req.contains("?key="));

        let body = r#"{
            "candidates": [
                {
                    "content": {
                        "parts": [
                            {
                                "text": "Sure, creating plan..."
                            },
                            {
                                "functionCall": {
                                    "name": "propose_commands",
                                    "args": {
                                        "label": "Gemini adjustments",
                                        "commands": []
                                    }
                                }
                            }
                        ]
                    }
                }
            ]
        }"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let secret = RedactedSecret("secret-key-789".to_string());
    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-1.5-flash",
            Some(&secret),
            &[AiChatRole {
                role: "user".to_string(),
                content: "optimize mix".to_string(),
            }],
            None,
            Some(serde_json::json!({})),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert!(res.text.contains("Sure, creating plan"));
    let batch = res.proposed_batch.unwrap();
    assert_eq!(
        batch.get("label").unwrap().as_str().unwrap(),
        "Gemini adjustments"
    );
}

#[tokio::test]
async fn test_chat_malformed_json_and_missing_tool() {
    let server = MockServer::start(|_req| {
        // Safe no-proposal state: no functionCall / tool_calls block
        let body = r#"{"choices": [{"message": {"content": "Hello, I cannot make adjustments right now."}}]}"#;
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "llama3",
            None,
            &[],
            None,
            Some(serde_json::json!({})),
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

    assert!(res.proposed_batch.is_none());
    assert_eq!(res.text, "Hello, I cannot make adjustments right now.");
}

#[tokio::test]
async fn test_chat_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            thread::sleep(Duration::from_secs(2));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n{}");
        }
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &format!("http://127.0.0.1:{}", port),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_millis(100),
            true,
        )
        .await;

    assert!(res.is_err());
}

#[tokio::test]
async fn test_chat_429_error() {
    let server = MockServer::start(|_req| {
        (
            "HTTP/1.1 429 Too Many Requests".to_string(),
            "Rate limit exceeded".to_string(),
        )
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;

    assert!(res.is_err());
    assert!(res.err().unwrap().contains("429"));
}

#[tokio::test]
async fn test_chat_5xx_error() {
    let server = MockServer::start(|_req| {
        (
            "HTTP/1.1 500 Internal Server Error".to_string(),
            "Server error".to_string(),
        )
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;

    assert!(res.is_err());
    assert!(res.err().unwrap().contains("500"));
}

#[tokio::test]
async fn test_redirect_rejection() {
    let server = MockServer::start(|_req| {
        (
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9999/redirected".to_string(),
            "".to_string(),
        )
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;

    // The client builder blocks redirects, so this should return an error
    assert!(res.is_err());
}

#[tokio::test]
async fn test_cancellation_prevents_late_proposal() {
    let registry = AiRequestRegistry::new();
    let req_id = "req-cancellation-test".to_string();

    let (generation, cancellation_token) = registry.register(req_id.clone());

    // Spawn a delayed response server
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            thread::sleep(Duration::from_millis(500));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        }
    });

    let provider = RealAiProvider;
    let endpoint = format!("http://127.0.0.1:{}", port);
    let provider_fut = provider.chat(
        &AiProviderKind::Ollama,
        &endpoint,
        "llama3",
        None,
        &[],
        None,
        None,
        None,
        Duration::from_secs(5),
        true,
    );

    // Cancel the request registry in another thread or before execution resolves
    registry.cancel(&req_id);

    let chat_res = tokio::select! {
        res = provider_fut => {
            registry.unregister(&req_id, generation);
            res
        }
        _ = cancellation_token.cancelled() => {
            registry.unregister(&req_id, generation);
            Err("Cancelled".to_string())
        }
    };

    assert!(chat_res.is_err());
    assert_eq!(chat_res.err().unwrap(), "Cancelled");
}

#[test]
fn stale_ai_request_completion_does_not_unregister_reused_id() {
    let registry = AiRequestRegistry::new();
    let request_id = "reused-request".to_owned();
    let (old_generation, old_token) = registry.register(request_id.clone());
    let (new_generation, new_token) = registry.register(request_id.clone());
    assert!(old_token.is_cancelled());
    assert!(!new_token.is_cancelled());

    registry.unregister(&request_id, old_generation);
    registry.cancel(&request_id);
    assert!(new_token.is_cancelled());
    registry.unregister(&request_id, new_generation);
}

#[tokio::test]
async fn test_gemini_request_payload_json_schema() {
    let mock = MockServer::start(|req| {
        // Assert that the request contains "parametersJsonSchema" and type "object"
        assert!(req.contains("parametersJsonSchema"));
        assert!(req.contains("\"type\":\"object\""));
        // Gemini ignores `const`, so tags must arrive as one-value enums.
        assert!(!req.contains("\"const\""));
        assert!(req.contains("\"enum\":[\"add_track\"]"));

        let body = serde_json::json!({
            "candidates": [{
                "content": {
                    "parts": [{
                        "text": "Gemini answer"
                    }]
                }
            }]
        });
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "test": {"type": "string"},
            "kind": {"const": "add_track", "type": "string"}
        }
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Gemini,
            &mock.endpoint(),
            "gemini-2.5-flash",
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "hello".to_string(),
            }],
            None,
            Some(schema),
            None,
            Duration::from_secs(5),
            true,
        )
        .await;

    assert!(res.is_ok());
    let response = res.unwrap();
    assert_eq!(response.text, "Gemini answer");
}

#[tokio::test]
async fn test_strict_tool_calls_validation() {
    // 1. Multiple tool calls rejection
    let mock_multi = MockServer::start(|_| {
        let body = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "thinking...",
                    "tool_calls": [
                        {
                            "type": "function",
                            "function": {
                                "name": "propose_commands",
                                "arguments": "{}"
                            }
                        },
                        {
                            "type": "function",
                            "function": {
                                "name": "propose_commands",
                                "arguments": "{}"
                            }
                        }
                    ]
                }
            }]
        });
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let provider = RealAiProvider;
    let res = provider
        .chat(
            &AiProviderKind::Ollama,
            &mock_multi.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;
    assert!(res.is_err());
    assert!(res.err().unwrap().contains("Multiple tool calls"));

    // 2. Wrong tool name rejection
    let mock_wrong = MockServer::start(|_| {
        let body = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "thinking...",
                    "tool_calls": [
                        {
                            "type": "function",
                            "function": {
                                "name": "execute_commands_hack",
                                "arguments": "{}"
                            }
                        }
                    ]
                }
            }]
        });
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let res_wrong = provider
        .chat(
            &AiProviderKind::Ollama,
            &mock_wrong.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;
    assert!(res_wrong.is_err());
    assert!(res_wrong.err().unwrap().contains("Unsupported tool name"));

    // 3. Malformed arguments rejection
    let mock_malformed = MockServer::start(|_| {
        let body = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "thinking...",
                    "tool_calls": [
                        {
                            "type": "function",
                            "function": {
                                "name": "propose_commands",
                                "arguments": "{malformed json"
                            }
                        }
                    ]
                }
            }]
        });
        ("HTTP/1.1 200 OK".to_string(), body.to_string())
    });

    let res_malformed = provider
        .chat(
            &AiProviderKind::Ollama,
            &mock_malformed.endpoint(),
            "llama3",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await;
    assert!(res_malformed.is_err());
    assert!(
        res_malformed
            .err()
            .unwrap()
            .contains("Invalid arguments for propose_commands")
    );
}

async fn assert_live_local_generation(provider_kind: AiProviderKind, endpoint: &str, model: &str) {
    let provider = RealAiProvider;
    let models = provider
        .list_models(
            &provider_kind,
            endpoint,
            None,
            Duration::from_secs(30),
            false,
        )
        .await
        .expect("live local model listing must succeed");
    assert!(
        models.iter().any(|candidate| candidate.id == model),
        "configured live model {model:?} was not advertised by {endpoint}; advertised: {:?}",
        models
            .iter()
            .map(|candidate| &candidate.id)
            .collect::<Vec<_>>()
    );

    let schema = serde_json::to_value(schemars::schema_for!(float_core::Batch)).unwrap();
    let response = provider
        .chat(
            &provider_kind,
            endpoint,
            model,
            None,
            &[AiChatRole {
                role: "user".to_string(),
                content: "Use propose_commands to propose exactly one new audio track named Live Provider Test. Do not merely describe the change.".to_string(),
            }],
            Some("You are the Float DAW editing partner. Always use the requested tool and return a valid command Batch."),
            Some(schema),
            None,
            Duration::from_secs(300),
            false,
        )
        .await
        .expect("live local generation must succeed through RealAiProvider");

    let proposed = response
        .proposed_batch
        .expect("live model must return a propose_commands tool call");
    let batch: float_core::Batch = serde_json::from_value(proposed)
        .expect("live propose_commands arguments must deserialize as a Float Batch");
    assert_eq!(batch.commands.len(), 1);
    assert!(matches!(
        batch.commands[0],
        float_core::Command::AddTrack(_)
    ));
}

#[tokio::test]
#[ignore = "requires a running Ollama server and a local tool-capable model"]
async fn live_ollama_generates_valid_float_batch() {
    let endpoint = std::env::var("FLOAT_LIVE_OLLAMA_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
    let model =
        std::env::var("FLOAT_LIVE_OLLAMA_MODEL").unwrap_or_else(|_| "qwen3.6:27b".to_string());
    assert_live_local_generation(AiProviderKind::Ollama, &endpoint, &model).await;
}

#[tokio::test]
#[ignore = "requires a running LM Studio server and a local tool-capable model"]
async fn live_lm_studio_generates_valid_float_batch() {
    let endpoint = std::env::var("FLOAT_LIVE_LM_STUDIO_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:1234".to_string());
    let model = std::env::var("FLOAT_LIVE_LM_STUDIO_MODEL")
        .unwrap_or_else(|_| "qwen/qwen3.6-27b".to_string());
    assert_live_local_generation(AiProviderKind::LmStudio, &endpoint, &model).await;
}

#[tokio::test]
#[ignore = "requires FLOAT_GEMINI_API_KEY and a billed Gemini API project"]
async fn live_gemini_generates_valid_float_batch_and_streams_text() {
    let secret = RedactedSecret(
        std::env::var("FLOAT_GEMINI_API_KEY").expect("FLOAT_GEMINI_API_KEY must be set"),
    );
    let model =
        std::env::var("FLOAT_LIVE_GEMINI_MODEL").unwrap_or_else(|_| "gemini-3.8-flash".to_string());
    let provider = RealAiProvider;

    // An empty endpoint means the official Gemini origin, as in production.
    let models = provider
        .list_models(
            &AiProviderKind::Gemini,
            "",
            Some(&secret),
            Duration::from_secs(30),
            false,
        )
        .await
        .expect("live Gemini model listing must succeed");
    assert!(
        models.iter().any(|candidate| candidate.id == model),
        "{model:?} was not advertised; advertised: {:?}",
        models
            .iter()
            .map(|candidate| &candidate.id)
            .collect::<Vec<_>>()
    );

    let schema = serde_json::to_value(schemars::schema_for!(float_core::Batch)).unwrap();
    let response = provider
        .chat(
            &AiProviderKind::Gemini,
            "",
            &model,
            Some(&secret),
            &[AiChatRole {
                role: "user".to_string(),
                content: "Use propose_commands to propose exactly one new audio track named Live Provider Test. Do not merely describe the change.".to_string(),
            }],
            Some("You are the Float DAW editing partner. Always use the requested tool and return a valid command Batch."),
            Some(schema),
            None,
            Duration::from_secs(300),
            false,
        )
        .await
        .expect("live Gemini tool generation must succeed through RealAiProvider");
    let proposed = response
        .proposed_batch
        .expect("live model must return a propose_commands tool call");
    let batch: float_core::Batch = serde_json::from_value(proposed)
        .expect("live propose_commands arguments must deserialize as a Float Batch");
    assert_eq!(batch.commands.len(), 1);
    assert!(matches!(
        batch.commands[0],
        float_core::Command::AddTrack(_)
    ));
    let telemetry = response.telemetry.expect("Gemini reports usage metadata");
    assert!(telemetry.input_tokens.is_some_and(|tokens| tokens > 0));

    let streamed = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&streamed);
    let response = provider
        .chat(
            &AiProviderKind::Gemini,
            "",
            &model,
            Some(&secret),
            &[AiChatRole {
                role: "user".to_string(),
                content: "In one short sentence, what is a DAW?".to_string(),
            }],
            None,
            None,
            Some(Arc::new(move |delta| sink.lock().unwrap().push_str(&delta))),
            Duration::from_secs(120),
            false,
        )
        .await
        .expect("live Gemini streaming must succeed");
    assert!(!response.text.trim().is_empty());
    assert_eq!(*streamed.lock().unwrap(), response.text);
    assert!(response.proposed_batch.is_none());
}

fn tool_request<'a>(messages: &'a [HarnessMessage], tools: &'a [ToolSpec]) -> ToolChatRequest<'a> {
    ToolChatRequest {
        image_limit: None,
        system: "system",
        messages,
        tools,
        require_tool: true,
        on_stream: None,
        reasoning: false,
        effort: None,
    }
}

fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "finish".into(),
            description: "Finish the task".into(),
            parameters: serde_json::json!({"type":"object","properties":{"message":{"type":"string"}}}),
        },
        ToolSpec {
            name: "ask_user".into(),
            description: "Ask the user".into(),
            parameters: serde_json::json!({"type":"object","properties":{"question":{"type":"string"}}}),
        },
    ]
}

fn prior_messages() -> Vec<HarnessMessage> {
    vec![
        HarnessMessage::User {
            content: "start".into(),
        },
        HarnessMessage::Assistant {
            text: "working".into(),
            tool_calls: vec![ToolCall {
                id: "call-7".into(),
                name: "finish".into(),
                arguments: serde_json::json!({"message":"ok"}),
                provider_echo: Some(serde_json::json!({"thoughtSignature":"signature"})),
            }],
            provider_echo: None,
        },
        HarnessMessage::ToolResult {
            call_id: "call-7".into(),
            name: "finish".into(),
            content: "done".into(),
            image: None,
            is_error: false,
        },
    ]
}

fn request_body(request: &str) -> serde_json::Value {
    serde_json::from_str(request.split("\r\n\r\n").nth(1).expect("request has body"))
        .expect("body is JSON")
}

#[tokio::test]
async fn gemini_native_tools_round_trip_calls_and_signature() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "ANY");
        assert_eq!(
            body["tools"][0]["functionDeclarations"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][1]["parts"][0]["text"], "working");
        assert_eq!(
            body["contents"][1]["parts"][1]["thoughtSignature"],
            "signature"
        );
        assert_eq!(
            body["contents"][2]["parts"][0]["functionResponse"]["name"],
            "finish"
        );
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 8192);
        // "call-7" was not issued by Gemini, so it is not echoed as an ID.
        assert!(
            body["contents"][2]["parts"][0]["functionResponse"]
                .get("id")
                .is_none()
        );
        let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
            {"functionCall":{"id":"g-1","name":"finish","args":{"message":"one"}},"thoughtSignature":"sig-1"},
            {"functionCall":{"id":"g-2","name":"ask_user","args":{"question":"two"}}}
        ]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(result.tool_calls.len(), 2);
    assert_eq!(result.tool_calls[0].id, "g-1");
    assert_eq!(result.tool_calls[1].id, "g-2");
    assert_eq!(
        result.tool_calls[0].provider_echo.as_ref().unwrap()["_gemini_provider_parts"][0]["functionCall"]
            ["id"],
        "g-1"
    );
    assert!(!result.recovered_from_text);
}

#[tokio::test]
async fn gemini_keeps_first_candidate_parts_call_ids_and_same_name_call_results() {
    let source_parts = serde_json::json!([
        {"text":"Question queued","thoughtSignature":"text-signature"},
        {"functionCall":{"id":"same-a","name":"ask_user","args":{"question":"first"}},"thoughtSignature":"call-signature"},
        {"functionCall":{"id":"same-b","name":"ask_user","args":{"question":"second"}}}
    ]);
    let first_server = MockServer::start({
        let source_parts = source_parts.clone();
        move |_request| {
            let response = serde_json::json!({"candidates":[
                {"finishReason":"STOP","content":{"parts":source_parts}},
                {"finishReason":"STOP","content":{"parts":[{"functionCall":{"id":"ignored","name":"finish","args":{"message":"wrong candidate"}}}]}}
            ]});
            ("HTTP/1.1 200 OK".into(), response.to_string())
        }
    });
    let tools = tool_specs();
    let first = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &first_server.endpoint(),
            "gemini-test",
            None,
            tool_request(&[], &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(first.text, "Question queued");
    assert_eq!(first.tool_calls.len(), 2);
    assert!(first.tool_calls.iter().all(|call| call.name == "ask_user"));
    assert_eq!(first.tool_calls[0].id, "same-a");
    assert_eq!(first.tool_calls[1].id, "same-b");

    let result_server = MockServer::start(move |request| {
        let body = request_body(&request);
        // The conversation starts with the model turn, so its parts come first.
        assert_eq!(body["contents"][0]["parts"], source_parts);
        assert_eq!(
            body["contents"][1]["parts"][0]["functionResponse"]["id"],
            "same-a"
        );
        assert_eq!(
            body["contents"][1]["parts"][1]["functionResponse"]["id"],
            "same-b"
        );
        let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"continued"}]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let messages = vec![
        HarnessMessage::Assistant {
            text: first.text,
            tool_calls: first.tool_calls,
            provider_echo: first.provider_echo,
        },
        HarnessMessage::ToolResult {
            call_id: "same-a".into(),
            name: "ask_user".into(),
            content: "answer one".into(),
            image: None,
            is_error: false,
        },
        HarnessMessage::ToolResult {
            call_id: "same-b".into(),
            name: "ask_user".into(),
            content: "answer two".into(),
            image: None,
            is_error: false,
        },
    ];
    let continued = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &result_server.endpoint(),
            "gemini-test",
            None,
            tool_request(&messages, &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(continued.text, "continued");
}

#[tokio::test]
async fn gemini_text_only_turn_preserves_signed_parts_for_the_next_request() {
    let signed_parts = serde_json::json!([
        {"text":"I checked the session.","thoughtSignature":"signed-text"}
    ]);
    let first_server = MockServer::start({
        let signed_parts = signed_parts.clone();
        move |_| {
            let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":signed_parts}}]});
            ("HTTP/1.1 200 OK".into(), response.to_string())
        }
    });
    let tools = tool_specs();
    let first = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &first_server.endpoint(),
            "gemini-test",
            None,
            tool_request(&[], &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(first.tool_calls.is_empty());
    assert_eq!(
        first.provider_echo.as_ref().unwrap()["_gemini_provider_parts"],
        signed_parts
    );

    let second_server = MockServer::start(move |request| {
        let body = request_body(&request);
        assert_eq!(body["contents"][0]["parts"], signed_parts);
        let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"continued"}]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let messages = vec![HarnessMessage::Assistant {
        text: first.text,
        tool_calls: first.tool_calls,
        provider_echo: first.provider_echo,
    }];
    let continued = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &second_server.endpoint(),
            "gemini-test",
            None,
            tool_request(&messages, &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(continued.text, "continued");
}

#[tokio::test]
async fn gemini_reuses_a_real_call_id_across_turns_without_losing_either_round_trip() {
    let tools = tool_specs();
    let messages = vec![
        HarnessMessage::Assistant {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "local-first".into(),
                name: "ask_user".into(),
                arguments: serde_json::json!({"question":"first"}),
                provider_echo: Some(
                    serde_json::json!({"_gemini_provider_parts":[{"functionCall":{"id":"same-real-id","name":"ask_user","args":{"question":"first"}}}]}),
                ),
            }],
            provider_echo: Some(
                serde_json::json!({"_gemini_provider_parts":[{"functionCall":{"id":"same-real-id","name":"ask_user","args":{"question":"first"}}}]}),
            ),
        },
        HarnessMessage::ToolResult {
            call_id: "local-first".into(),
            name: "ask_user".into(),
            content: "first answer".into(),
            image: None,
            is_error: false,
        },
        HarnessMessage::Assistant {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "local-second".into(),
                name: "ask_user".into(),
                arguments: serde_json::json!({"question":"second"}),
                provider_echo: Some(
                    serde_json::json!({"_gemini_provider_parts":[{"functionCall":{"id":"same-real-id","name":"ask_user","args":{"question":"second"}}}]}),
                ),
            }],
            provider_echo: Some(
                serde_json::json!({"_gemini_provider_parts":[{"functionCall":{"id":"same-real-id","name":"ask_user","args":{"question":"second"}}}]}),
            ),
        },
        HarnessMessage::ToolResult {
            call_id: "local-second".into(),
            name: "ask_user".into(),
            content: "second answer".into(),
            image: None,
            is_error: false,
        },
    ];
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(
            body["contents"][0]["parts"][0]["functionCall"]["args"]["question"],
            "first"
        );
        assert_eq!(
            body["contents"][1]["parts"][0]["functionResponse"]["id"],
            "same-real-id"
        );
        assert_eq!(
            body["contents"][2]["parts"][0]["functionCall"]["args"]["question"],
            "second"
        );
        assert_eq!(
            body["contents"][3]["parts"][0]["functionResponse"]["id"],
            "same-real-id"
        );
        let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"continued"}]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let continued = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            tool_request(&messages, &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(continued.text, "continued");
}

#[tokio::test]
async fn lm_studio_responses_native_tools_round_trip_and_decode_string_arguments() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["tool_choice"], "required");
        assert_eq!(body["tools"].as_array().unwrap().len(), 2);
        assert_eq!(body["input"][1]["role"], "assistant");
        assert_eq!(body["input"][2]["type"], "function_call");
        assert_eq!(body["input"][3]["type"], "function_call_output");
        let response = serde_json::json!({"status":"completed","output":[
            {"type":"function_call","call_id":"r1","name":"finish","arguments":"{\"message\":\"one\"}"},
            {"type":"function_call","call_id":"r2","name":"ask_user","arguments":"{\"question\":\"two\"}"}
        ]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(result.tool_calls.len(), 2);
    assert_eq!(result.tool_calls[0].arguments["message"], "one");
}

#[tokio::test]
async fn lm_studio_retries_the_known_malformed_tool_xml_error_once() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let server = MockServer::start_many(2, move |request| {
        let body = request_body(&request);
        assert_eq!(body["input"].as_array().unwrap().len(), 1);
        assert_eq!(body["input"][0]["role"], "user");
        assert!(
            body["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item.get("type").is_none())
        );
        seen.lock().unwrap().push(body);
        if seen.lock().unwrap().len() == 1 {
            (
                "HTTP/1.1 500 Internal Server Error".into(),
                serde_json::json!({
                    "error":{"message":"Engine protocol predict stream returned an error: {\"message\":\"model returned malformed tool XML\",\"type\":\"server_error\",\"code\":\"invalid_model_output\"}"},
                    "output":[{"type":"function_call","call_id":"pending","name":"finish","arguments":"{\\\"message\\\":\\\"unsafe\\\"}"}]
                })
                .to_string(),
            )
        } else {
            (
                "HTTP/1.1 200 OK".into(),
                serde_json::json!({
                    "status":"completed",
                    "output":[{"type":"message","content":[{"type":"output_text","text":"retry completed"}]}]
                })
                .to_string(),
            )
        }
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "local-model",
            None,
            tool_request(
                &[HarnessMessage::User {
                    content: "inspect".into(),
                }],
                &tools,
            ),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(result.text, "retry completed");
    assert!(
        result.tool_calls.is_empty(),
        "failed response call leaked into retry result"
    );
    let seen = requests.lock().unwrap();
    assert_eq!(
        seen.len(),
        2,
        "the explicit error should trigger exactly one retry"
    );
    assert_eq!(
        seen[0], seen[1],
        "retry must replay the model-only request unchanged"
    );
}

#[tokio::test]
async fn lm_studio_does_not_retry_generic_500_and_retries_tool_continuation_once() {
    let generic_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&generic_count);
    let generic_server = MockServer::start(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        (
            "HTTP/1.1 500 Internal Server Error".into(),
            serde_json::json!({"error":{"message":"opaque secret-token"}}).to_string(),
        )
    });
    let tools = tool_specs();
    let secret = RedactedSecret("secret-token".into());
    let generic_err = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &generic_server.endpoint(),
            "local-model",
            Some(&secret),
            tool_request(
                &[HarnessMessage::User {
                    content: "inspect".into(),
                }],
                &tools,
            ),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap_err();
    assert!(generic_err.contains("500"));
    assert!(!generic_err.contains("secret-token"));
    assert_eq!(generic_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    let continuation_requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&continuation_requests);
    let continuation_server = MockServer::start_many(2, move |request| {
        let body = request_body(&request);
        assert_eq!(body["input"][0]["type"], "function_call");
        assert_eq!(body["input"][1]["type"], "function_call_output");
        seen.lock().unwrap().push(body);
        if seen.lock().unwrap().len() == 1 {
            (
                "HTTP/1.1 500 Internal Server Error".into(),
                serde_json::json!({"error":{"message":"Engine protocol predict stream returned an error: {\"message\":\"model returned malformed tool XML\",\"type\":\"server_error\",\"code\":\"invalid_model_output\"}"}}).to_string(),
            )
        } else {
            (
                "HTTP/1.1 200 OK".into(),
                serde_json::json!({
                    "status":"completed",
                    "output":[{"type":"message","content":[{"type":"output_text","text":"continuation retry completed"}]}]
                })
                .to_string(),
            )
        }
    });
    let continuation = vec![
        HarnessMessage::Assistant {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "prior-call".into(),
                name: "ask_user".into(),
                arguments: serde_json::json!({"question":"continue?"}),
                provider_echo: None,
            }],
            provider_echo: None,
        },
        HarnessMessage::ToolResult {
            call_id: "prior-call".into(),
            name: "ask_user".into(),
            content: "yes".into(),
            image: None,
            is_error: false,
        },
    ];
    let continuation_result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &continuation_server.endpoint(),
            "local-model",
            None,
            tool_request(&continuation, &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(continuation_result.text, "continuation retry completed");
    assert!(continuation_result.tool_calls.is_empty());
    let seen = continuation_requests.lock().unwrap();
    assert_eq!(
        seen.len(),
        2,
        "continuation request should retry exactly once"
    );
    assert_eq!(
        seen[0], seen[1],
        "continuation retry must replay history unchanged"
    );
}

#[tokio::test]
async fn ollama_native_tools_round_trip_and_decode_string_arguments() {
    let server = MockServer::start(|request| {
        assert!(request.starts_with("POST /api/chat "));
        let body = request_body(&request);
        assert_eq!(body["tools"].as_array().unwrap().len(), 2);
        assert_eq!(body["options"]["num_predict"], 8192);
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"]["message"],
            "ok"
        );
        assert_eq!(body["messages"][3]["role"], "tool");
        let response = serde_json::json!({"done":true,"prompt_eval_count":17,"eval_count":9,"message":{"content":"","tool_calls":[
            {"function":{"name":"finish","arguments":{"message":"one"}}},
            {"id":"ollama-2","function":{"name":"ask_user","arguments":"{\"question\":\"two\"}"}}
        ]}});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(result.tool_calls.len(), 2);
    assert_eq!(result.tool_calls[0].id, "call-1");
    assert_eq!(result.tool_calls[1].arguments["question"], "two");
    let telemetry = result.telemetry.unwrap();
    assert_eq!(telemetry.input_tokens, Some(17));
    assert_eq!(telemetry.output_tokens, Some(9));
    assert_eq!(telemetry.max_output_tokens, Some(8192));
}

#[tokio::test]
async fn native_provider_errors_do_not_include_secret() {
    let server = MockServer::start(|_request| {
        (
            "HTTP/1.1 401 Unauthorized".into(),
            "invalid key SECRET-TO-HIDE".into(),
        )
    });
    let tools = tool_specs();
    let secret = RedactedSecret("SECRET-TO-HIDE".into());
    let error = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            Some(&secret),
            tool_request(&[], &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap_err();
    assert!(!error.contains("SECRET-TO-HIDE"));
}
#[tokio::test]
async fn test_chat_timeout_message_is_classifiable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            thread::sleep(Duration::from_secs(2));
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n{}");
        }
    });

    let provider = RealAiProvider;
    let err = provider
        .chat(
            &AiProviderKind::LmStudio,
            &format!("http://127.0.0.1:{}", port),
            "local-model",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_millis(100),
            true,
        )
        .await
        .expect_err("the request must time out");

    // The UI classifies timeouts by this phrase; reqwest's own Display text
    // ("error sending request for url (...)") does not contain it.
    assert!(err.contains("timed out"), "unexpected message: {err}");
}

#[tokio::test]
async fn test_chat_unreachable_endpoint_reports_connection_failure() {
    // Bind then drop, so the port is almost certainly closed.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };

    let provider = RealAiProvider;
    let err = provider
        .chat(
            &AiProviderKind::LmStudio,
            &format!("http://127.0.0.1:{}", port),
            "local-model",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .expect_err("the endpoint must be unreachable");

    assert!(
        err.contains("Could not connect"),
        "unexpected message: {err}"
    );
}

#[tokio::test]
async fn test_chat_forwards_provider_error_message() {
    // LM Studio answers an unknown/non-chat model with a structured 400 body;
    // that detail is the only actionable part of the failure.
    let server = MockServer::start(|_req| {
        (
            "HTTP/1.1 400 Bad Request".to_string(),
            r#"{"error":{"message":"Invalid model identifier \"text-embedding-nomic-embed-text-v1.5\".","type":"invalid_request_error","code":"model_not_found"}}"#.to_string(),
        )
    });

    let provider = RealAiProvider;
    let err = provider
        .chat(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "text-embedding-nomic-embed-text-v1.5",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .expect_err("a 400 response must be an error");

    assert!(err.contains("400"), "unexpected message: {err}");
    assert!(
        err.contains("Invalid model identifier"),
        "provider detail was dropped: {err}"
    );
}

#[tokio::test]
async fn test_http_error_does_not_forward_unstructured_body() {
    let server = MockServer::start(|_req| {
        (
            "HTTP/1.1 500 Internal Server Error".to_string(),
            "<html>internal path /Users/secret/trace.log</html>".to_string(),
        )
    });

    let provider = RealAiProvider;
    let err = provider
        .chat(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "local-model",
            None,
            &[],
            None,
            None,
            None,
            Duration::from_secs(5),
            true,
        )
        .await
        .expect_err("a 500 response must be an error");

    assert!(err.contains("500"), "unexpected message: {err}");
    assert!(
        !err.contains("/Users/secret"),
        "raw response body leaked: {err}"
    );
}

#[tokio::test]
async fn ai_work_has_no_time_limit_and_the_old_setting_is_ignored() {
    // A local model may prefill a large tool schema for minutes; the user
    // stops a request with Cancel instead of a timer.
    assert!(
        float_desktop::ai_provider::NO_AI_TIME_LIMIT >= Duration::from_secs(365 * 24 * 60 * 60)
    );
    assert_eq!(
        float_desktop::settings::AiSettings::default().timeout_seconds,
        None
    );
}

#[tokio::test]
async fn lm_studio_incomplete_responses_run_nothing_and_prose_is_not_promoted_over_native_calls() {
    let server = MockServer::start(|_request| {
        let response = serde_json::json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{"type":"function_call","call_id":"c1","name":"finish","arguments":"{\"message\":\"cut"}]
        });
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await;
    // The truncated arguments are not valid JSON either; neither path runs a call.
    let result = result.expect("invalid provider envelopes remain repairable responses");
    assert!(result.tool_calls.is_empty());
    assert!(result.incomplete_reason.is_some());

    let server = MockServer::start(|_request| {
        let response = serde_json::json!({
            "status": "completed",
            "output": [
                {"type":"message","content":[{"type":"output_text","text":"{\"name\":\"ask_user\",\"arguments\":{\"question\":\"from prose\"}}"}]},
                {"type":"function_call","call_id":"c2","name":"finish","arguments":"{\"message\":\"native\"}"}
            ]
        });
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].name, "finish");
    assert!(!result.recovered_from_text);
}

#[tokio::test]
async fn lm_studio_requires_completed_status_and_rejects_malformed_call_arguments_without_error() {
    for status in [Some("failed"), Some("cancelled"), Some("in_progress"), None] {
        let server = MockServer::start(move |_request| {
            let mut response = serde_json::json!({"output":[{"type":"function_call","call_id":"c1","name":"finish","arguments":{"message":"must not run"}}]});
            if let Some(status) = status {
                response["status"] = serde_json::Value::String(status.to_owned());
            }
            ("HTTP/1.1 200 OK".into(), response.to_string())
        });
        let tools = tool_specs();
        let result = RealAiProvider
            .chat_tools(
                &AiProviderKind::LmStudio,
                &server.endpoint(),
                "model",
                None,
                tool_request(&[], &tools),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert!(result.tool_calls.is_empty());
        assert!(result.incomplete_reason.is_some());
    }

    let server = MockServer::start(|_request| {
        let response = serde_json::json!({"status":"completed","output":[{"type":"function_call","name":"finish","arguments":"not-json"}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            tool_request(&[], &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(result.tool_calls.is_empty());
    assert!(
        result
            .incomplete_reason
            .unwrap()
            .contains("invalid tool arguments")
    );
}

#[tokio::test]
async fn ollama_requires_done_and_returns_malformed_arguments_as_incomplete() {
    for done in [None, Some(false)] {
        let server = MockServer::start(move |_request| {
            let mut response = serde_json::json!({"message":{"tool_calls":[{"function":{"name":"finish","arguments":{"message":"must not run"}}}]}});
            if let Some(done) = done {
                response["done"] = serde_json::Value::Bool(done);
            }
            ("HTTP/1.1 200 OK".into(), response.to_string())
        });
        let tools = tool_specs();
        let result = RealAiProvider
            .chat_tools(
                &AiProviderKind::Ollama,
                &server.endpoint(),
                "model",
                None,
                tool_request(&[], &tools),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert!(result.tool_calls.is_empty());
        assert!(result.incomplete_reason.is_some());
    }

    let server = MockServer::start(|_request| {
        let response = serde_json::json!({"done":true,"message":{"tool_calls":[{"function":{"name":"finish","arguments":"[]"}}]}});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "model",
            None,
            tool_request(&[], &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(result.tool_calls.is_empty());
    assert!(
        result
            .incomplete_reason
            .unwrap()
            .contains("invalid tool arguments")
    );
}

#[tokio::test]
async fn gemini_calls_from_a_response_stopped_early_are_not_returned() {
    let server = MockServer::start(|_request| {
        let response = serde_json::json!({"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[
            {"functionCall":{"name":"finish","args":{"message":"partial"}}}
        ]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(result.tool_calls.is_empty());
    assert_eq!(
        result.incomplete_reason.as_deref(),
        Some("Gemini stopped with MAX_TOKENS")
    );
}

#[tokio::test]
async fn gemini_tool_free_summary_preserves_completion_status() {
    for (finish_reason, expected) in [
        ("MAX_TOKENS", Some("Gemini stopped with MAX_TOKENS")),
        ("STOP", None),
    ] {
        let server = MockServer::start(move |request| {
            let (_, body) = request.split_once("\r\n\r\n").unwrap();
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            assert!(body.get("tools").is_none());
            assert!(body.get("toolConfig").is_none());
            let response = serde_json::json!({"candidates":[{"finishReason":finish_reason,
                "content":{"parts":[{"text":"Keep the drums dry"}]}}]});
            ("HTTP/1.1 200 OK".into(), response.to_string())
        });
        let messages = [HarnessMessage::User {
            content: "Summarize the old conversation".into(),
        }];
        let result = RealAiProvider
            .chat_tools(
                &AiProviderKind::Gemini,
                &server.endpoint(),
                "gemini-test",
                None,
                ToolChatRequest {
                    image_limit: None,
                    require_tool: false,
                    ..tool_request(&messages, &[])
                },
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert_eq!(result.text, "Keep the drums dry");
        assert_eq!(result.incomplete_reason.as_deref(), expected);
        assert!(result.tool_calls.is_empty());
    }
}

#[tokio::test]
async fn gemini_missing_finish_reason_and_invalid_arguments_are_incomplete() {
    for response in [
        serde_json::json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"finish","args":{"message":"partial"}}}]}}]}),
        serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"functionCall":{"name":"finish","args":[]}}]}}]}),
    ] {
        let server =
            MockServer::start(move |_request| ("HTTP/1.1 200 OK".into(), response.to_string()));
        let tools = tool_specs();
        let result = RealAiProvider
            .chat_tools(
                &AiProviderKind::Gemini,
                &server.endpoint(),
                "gemini-test",
                None,
                tool_request(&[], &tools),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert!(result.tool_calls.is_empty());
        assert!(result.incomplete_reason.is_some());
    }
}

fn collecting_callback() -> (ToolStreamCallback, Arc<Mutex<Vec<ToolStreamDelta>>>) {
    let deltas = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&deltas);
    let callback: ToolStreamCallback = Arc::new(move |delta| sink.lock().unwrap().push(delta));
    (callback, deltas)
}

fn streaming_request<'a>(
    messages: &'a [HarnessMessage],
    tools: &'a [ToolSpec],
    callback: ToolStreamCallback,
    reasoning: bool,
) -> ToolChatRequest<'a> {
    ToolChatRequest {
        image_limit: None,
        on_stream: Some(callback),
        reasoning,
        ..tool_request(messages, tools)
    }
}

fn sse(events: &[serde_json::Value]) -> String {
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

fn text_of(deltas: &[ToolStreamDelta], thinking: bool) -> String {
    deltas
        .iter()
        .filter_map(|delta| match (delta, thinking) {
            (ToolStreamDelta::Thinking(t), true) | (ToolStreamDelta::Text(t), false) => {
                Some(t.as_str())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn gemini_tool_stream_separates_thoughts_and_keeps_provider_echo() {
    let server = MockServer::start(|request| {
        assert!(
            request.starts_with("POST /v1beta/models/gemini-test:streamGenerateContent?alt=sse ")
        );
        let body = request_body(&request);
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
        let body = sse(&[
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":"Plan ","thought":true}]}}]}),
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":"mix.","thought":true}]}}]}),
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":"Measuring "}]}}]}),
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":"now."}]}}]}),
            serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
                {"functionCall":{"id":"g-1","name":"finish","args":{"message":"one"}},"thoughtSignature":"sig-1"}
            ]}}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":3,"thoughtsTokenCount":2}}),
        ]);
        ("HTTP/1.1 200 OK".into(), body)
    });
    let tools = tool_specs();
    let (callback, deltas) = collecting_callback();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            streaming_request(&prior_messages(), &tools, callback, true),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    let deltas = deltas.lock().unwrap();
    assert_eq!(text_of(&deltas, true), "Plan mix.");
    assert_eq!(text_of(&deltas, false), "Measuring now.");
    assert_eq!(deltas[0], ToolStreamDelta::Thinking("Plan ".into()));
    assert_eq!(result.text, "Measuring now.");
    assert!(result.incomplete_reason.is_none());
    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].id, "g-1");
    let parts = &result.provider_echo.as_ref().unwrap()["_gemini_provider_parts"];
    assert_eq!(parts[0]["text"], "Plan mix.");
    assert_eq!(parts[0]["thought"], true);
    assert_eq!(parts[1]["text"], "Measuring now.");
    assert_eq!(parts[2]["thoughtSignature"], "sig-1");
    assert_eq!(result.telemetry.unwrap().reasoning_tokens, Some(2));
}

#[tokio::test]
async fn gemini_tool_stream_reports_missing_finish_as_incomplete() {
    let server = MockServer::start(|_request| {
        let body =
            sse(&[serde_json::json!({"candidates":[{"content":{"parts":[{"text":"Hi"}]}}]})]);
        ("HTTP/1.1 200 OK".into(), body)
    });
    let tools = tool_specs();
    let (callback, _deltas) = collecting_callback();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            streaming_request(&prior_messages(), &tools, callback, false),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(result.incomplete_reason.is_some());
    assert!(result.tool_calls.is_empty());
}

#[tokio::test]
async fn gemini_without_stream_callback_keeps_the_non_streaming_request() {
    let server = MockServer::start(|request| {
        assert!(request.starts_with("POST /v1beta/models/gemini-test:generateContent "));
        assert!(
            request_body(&request)["generationConfig"]
                .get("thinkingConfig")
                .is_none()
        );
        let response = serde_json::json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
            {"functionCall":{"id":"g-1","name":"finish","args":{}}}
        ]}}]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    RealAiProvider
        .chat_tools(
            &AiProviderKind::Gemini,
            &server.endpoint(),
            "gemini-test",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn lm_studio_tool_stream_routes_reasoning_and_think_tags_away_from_text() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["stream"], true);
        assert_eq!(body["reasoning"]["effort"], "medium");
        let completed = serde_json::json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","content":[{"type":"output_text","text":"<think>inner</think>Measuring."}]},
            {"type":"function_call","call_id":"r1","name":"finish","arguments":"{\"message\":\"one\"}"}
        ],"usage":{"input_tokens":4,"output_tokens":6}}});
        let body = sse(&[
            serde_json::json!({"type":"response.reasoning_text.delta","delta":"Think "}),
            serde_json::json!({"type":"response.reasoning_summary_text.delta","delta":"more."}),
            serde_json::json!({"type":"response.output_text.delta","delta":"<thi"}),
            serde_json::json!({"type":"response.output_text.delta","delta":"nk>inner</th"}),
            serde_json::json!({"type":"response.output_text.delta","delta":"ink>Measu"}),
            serde_json::json!({"type":"response.output_text.delta","delta":"ring."}),
            completed,
        ]);
        ("HTTP/1.1 200 OK".into(), body)
    });
    let tools = tool_specs();
    let (callback, deltas) = collecting_callback();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            streaming_request(&prior_messages(), &tools, callback, true),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    let deltas = deltas.lock().unwrap();
    assert_eq!(text_of(&deltas, true), "Think more.inner");
    assert_eq!(text_of(&deltas, false), "Measuring.");
    assert_eq!(result.text, "Measuring.");
    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].arguments["message"], "one");
    assert!(result.incomplete_reason.is_none());
    assert_eq!(result.telemetry.unwrap().input_tokens, Some(4));
}

#[tokio::test]
async fn lm_studio_stream_without_completion_event_is_incomplete() {
    let server = MockServer::start(|_request| {
        let body = sse(&[serde_json::json!({"type":"response.output_text.delta","delta":"Hi"})]);
        ("HTTP/1.1 200 OK".into(), body)
    });
    let tools = tool_specs();
    let (callback, _deltas) = collecting_callback();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            streaming_request(&prior_messages(), &tools, callback, false),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    assert!(result.incomplete_reason.is_some());
}

#[tokio::test]
async fn lm_studio_without_stream_callback_keeps_effort_none_and_non_streaming() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["stream"], false);
        assert_eq!(body["reasoning"]["effort"], "none");
        let response = serde_json::json!({"status":"completed","output":[
            {"type":"function_call","call_id":"r1","name":"finish","arguments":"{}"}
        ]});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    RealAiProvider
        .chat_tools(
            &AiProviderKind::LmStudio,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn ollama_tool_stream_separates_thinking_and_aggregates_calls_and_usage() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["stream"], true);
        assert_eq!(body["think"], true);
        let lines = [
            serde_json::json!({"message":{"role":"assistant","thinking":"Hmm "},"done":false}),
            serde_json::json!({"message":{"role":"assistant","thinking":"ok."},"done":false}),
            serde_json::json!({"message":{"role":"assistant","content":"Measuring "},"done":false}),
            serde_json::json!({"message":{"role":"assistant","content":"now.","tool_calls":[
                {"function":{"name":"finish","arguments":{"message":"one"}}}
            ]},"done":false}),
            serde_json::json!({"message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","prompt_eval_count":17,"eval_count":9}),
        ];
        let body = lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        ("HTTP/1.1 200 OK".into(), body)
    });
    let tools = tool_specs();
    let (callback, deltas) = collecting_callback();
    let result = RealAiProvider
        .chat_tools(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "model",
            None,
            streaming_request(&prior_messages(), &tools, callback, true),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
    let deltas = deltas.lock().unwrap();
    assert_eq!(text_of(&deltas, true), "Hmm ok.");
    assert_eq!(text_of(&deltas, false), "Measuring now.");
    assert_eq!(result.text, "Measuring now.");
    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].id, "call-1");
    assert!(result.incomplete_reason.is_none());
    let telemetry = result.telemetry.unwrap();
    assert_eq!(telemetry.input_tokens, Some(17));
    assert_eq!(telemetry.output_tokens, Some(9));
}

#[tokio::test]
async fn ollama_without_stream_callback_keeps_the_original_body() {
    let server = MockServer::start(|request| {
        let body = request_body(&request);
        assert_eq!(body["stream"], false);
        assert!(body.get("think").is_none());
        let response = serde_json::json!({"done":true,"message":{"content":"","tool_calls":[
            {"function":{"name":"finish","arguments":{}}}
        ]}});
        ("HTTP/1.1 200 OK".into(), response.to_string())
    });
    let tools = tool_specs();
    RealAiProvider
        .chat_tools(
            &AiProviderKind::Ollama,
            &server.endpoint(),
            "model",
            None,
            tool_request(&prior_messages(), &tools),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn local_tool_streams_reject_oversized_unterminated_frames() {
    // Exercise the HTTP readers, not only the decoder. Both formats must fail
    // with a controlled error before parsing or executing any tool arguments.
    for provider in [AiProviderKind::LmStudio, AiProviderKind::Ollama] {
        let server =
            MockServer::start(|_| ("HTTP/1.1 200 OK".into(), "x".repeat(8 * 1024 * 1024 + 1)));
        let tools = tool_specs();
        let (callback, deltas) = collecting_callback();
        let result = RealAiProvider
            .chat_tools(
                &provider,
                &server.endpoint(),
                "model",
                None,
                streaming_request(&prior_messages(), &tools, callback, false),
                Duration::from_secs(10),
                true,
            )
            .await;
        let error = result
            .map(|_| ())
            .expect_err("an oversized frame must fail");
        assert!(error.contains("frame exceeds the size limit"), "{error}");
        assert!(deltas.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn local_tool_streams_reject_malformed_final_frames_without_separator() {
    for provider in [AiProviderKind::LmStudio, AiProviderKind::Ollama] {
        let is_sse = provider == AiProviderKind::LmStudio;
        let server = MockServer::start(move |_| {
            (
                "HTTP/1.1 200 OK".into(),
                if is_sse { "data: {" } else { "{" }.into(),
            )
        });
        let tools = tool_specs();
        let (callback, deltas) = collecting_callback();
        let result = RealAiProvider
            .chat_tools(
                &provider,
                &server.endpoint(),
                "model",
                None,
                streaming_request(&prior_messages(), &tools, callback, false),
                Duration::from_secs(5),
                true,
            )
            .await;
        let error = result
            .map(|_| ())
            .expect_err("malformed final JSON must fail");
        assert!(error.contains("Invalid"), "{error}");
        assert!(deltas.lock().unwrap().is_empty());
    }
}

fn excessive_length_server(status: &str) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let status = status.to_owned();
    let handle = thread::spawn(move || {
        let mut stream = accept_mock_connection(&listener);
        read_mock_request(&mut stream).expect("read complete mock request");
        // Declare an oversized body but send no body: rejection must happen
        // from the header, without allocating or waiting for those bytes.
        let header = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 67108865\r\nContent-Type: application/json\r\n\r\n"
        );
        stream
            .write_all(header.as_bytes())
            .expect("write oversized length header");
        stream.flush().expect("flush oversized length header");
    });
    MockServer {
        port,
        handle: Some(handle),
    }
}

#[tokio::test]
async fn local_nonstream_and_error_responses_reject_excessive_declared_length() {
    for provider in [AiProviderKind::LmStudio, AiProviderKind::Ollama] {
        for (status, streaming) in [
            ("200 OK", false),
            ("500 Internal Server Error", false),
            ("500 Internal Server Error", true),
        ] {
            let server = excessive_length_server(status);
            let tools = tool_specs();
            let (callback, deltas) = collecting_callback();
            let messages = prior_messages();
            let request = if streaming {
                streaming_request(&messages, &tools, callback, false)
            } else {
                tool_request(&messages, &tools)
            };
            let result = RealAiProvider
                .chat_tools(
                    &provider,
                    &server.endpoint(),
                    "model",
                    None,
                    request,
                    Duration::from_secs(5),
                    true,
                )
                .await;
            let error = result
                .map(|_| ())
                .expect_err("oversized declared body must fail");
            assert!(
                error.contains("response body exceeds the size limit"),
                "{error}"
            );
            if status.starts_with("500") {
                assert!(error.starts_with("HTTP error: status 500"), "{error}");
            }
            assert!(deltas.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn local_nonstream_responses_report_malformed_json_without_body_contents() {
    for provider in [AiProviderKind::LmStudio, AiProviderKind::Ollama] {
        let server =
            MockServer::start(|_| ("HTTP/1.1 200 OK".into(), "{private_invalid_json".into()));
        let tools = tool_specs();
        let result = RealAiProvider
            .chat_tools(
                &provider,
                &server.endpoint(),
                "model",
                None,
                tool_request(&prior_messages(), &tools),
                Duration::from_secs(5),
                true,
            )
            .await;
        let error = result.map(|_| ()).expect_err("malformed JSON must fail");
        assert_eq!(
            error,
            "The provider returned a response body that could not be decoded."
        );
        assert!(!error.contains("private_invalid_json"));
    }
}
