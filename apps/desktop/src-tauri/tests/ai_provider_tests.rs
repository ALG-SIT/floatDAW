//! Integration tests for AI provider implementation.

use float_desktop::ai_provider::{
    AiChatRole, AiProvider, AiProviderKind, AiRequestRegistry, GenerationControl,
    GenerationUseCase, RealAiProvider, ReasoningMode, validate_endpoint,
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
    _handle: thread::JoinHandle<()>,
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

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(String) -> (String, String) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0; 8192];
                if let Ok(n) = stream.read(&mut buf) {
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let (status_line, body) = handler(request);
                    let response = format!(
                        "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        status_line,
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            }
        });
        Self {
            port,
            _handle: handle,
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
        let body = r#"{"models": [{"name": "models/gemini-1.5-flash", "displayName": "Flash"}]}"#;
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
    assert_eq!(models[0].id, "gemini-1.5-flash");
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
            "test": {"type": "string"}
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
async fn test_default_ai_timeout_allows_local_model_generation() {
    // A local model must prefill the ~15k-token `propose_commands` schema before
    // emitting a token; the old 30s default expired mid-generation.
    let configured = float_desktop::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS;
    assert!(
        configured >= 120,
        "default timeout {configured}s is too short for local providers"
    );
    assert_eq!(
        float_desktop::settings::AiSettings::default().timeout_seconds,
        Some(configured),
        "settings default drifted from DEFAULT_AI_TIMEOUT_SECONDS"
    );
}
