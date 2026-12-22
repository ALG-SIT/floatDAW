use super::*;

#[test]
fn authorization_parameters_and_pkce() {
    let mut r = Registration {
        host_id: "urn:uuid:test".into(),
        ..Default::default()
    };
    let url = authorize_url(
        &r,
        None,
        "http://127.0.0.1:1455/auth/callback",
        "state",
        "nonce",
        "verifier",
        false,
    )
    .unwrap();
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "dynamic_agent_client");
    assert_eq!(q["agent_name_hint"], "Float DAW");
    assert_eq!(q["redirect_uri"], "http://127.0.0.1:1455/auth/callback");
    assert_eq!(
        q["code_challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(b"verifier"))
    );
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["scope"], SCOPES);
    r.client_id = Some("issued".into());
    let c = Credentials {
        email: None,
        sub: "subject".into(),
        client_id: "issued".into(),
        id_token: "secret-hint".into(),
        access_token: "secret-access".into(),
        refresh_token: Some("secret-refresh".into()),
        expiry: 0,
        scopes: vec![],
        saved_at: 0,
    };
    let url = authorize_url(
        &r,
        Some(&c),
        "http://127.0.0.1:1234/auth/callback",
        "s",
        "n",
        "v",
        true,
    )
    .unwrap();
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert!(!q.contains_key("agent_name_hint"));
    assert_eq!(q["id_token_hint"], "secret-hint");
    assert_eq!(q["prompt"], "consent");
}

#[test]
fn callback_rejects_invalid_or_incomplete_attempts() {
    assert!(callback("state=wrong&code=c&client_id=i", "s", None).is_err());
    assert!(callback("state=s&error=access_denied", "s", None).is_err());
    assert!(callback("state=s&code=c", "s", None).is_err());
    assert!(callback("state=s&code=c&client_id=other", "s", Some("issued")).is_err());
    assert_eq!(
        callback("state=s&code=c", "s", Some("issued")).unwrap(),
        ("c".into(), "issued".into())
    );
}

#[test]
fn scope_and_secrets_are_not_exposed() {
    let c = Credentials {
        email: Some("a@example.com".into()),
        sub: "s".into(),
        client_id: "i".into(),
        id_token: "id-secret".into(),
        access_token: "access-secret".into(),
        refresh_token: Some("refresh-secret".into()),
        expiry: 0,
        scopes: vec!["openid".into()],
        saved_at: 0,
    };
    let status = status_for(&Registration::default(), Some(&c));
    assert!(status.signed_in);
    assert!(!status.plan_allowed);
    assert!(!format!("{status:?}").contains("secret"));
    assert_eq!(
        format!("{:?}", RedactedSecret(c.access_token)),
        "[REDACTED]"
    );
}

#[test]
fn unsigned_or_malformed_id_tokens_are_rejected() {
    assert!(
        verify_id_token(
            "bad.token.value",
            &serde_json::json!({"keys": []}),
            "client",
            "nonce"
        )
        .is_err()
    );
}

fn credentials() -> Credentials {
    Credentials {
        email: None,
        sub: "s".into(),
        client_id: "client".into(),
        id_token: "id".into(),
        access_token: "old".into(),
        refresh_token: Some("refresh".into()),
        expiry: 0,
        scopes: vec!["offline_access".into(), "chatgpt.tokens.use.direct".into()],
        saved_at: 0,
    }
}

#[test]
fn signed_jwt_validates_signature_and_claims() {
    let der = base64::engine::general_purpose::STANDARD.decode("MIIEvgIBADANBgkqhkiG9w0BAQEFAASCBKgwggSkAgEAAoIBAQDQ08+bhksgBGCWl82H5J1EozESenY/6sDh3L4w+Z/48lJnuXC95DyjPssePYrKLcXXWlkkUhspiuI4LcfVEg47wyVR8TYxXWh8xRd3G+U1vsiz5H2N11aGQEKo/IMu8l4n1ffk5j6U3ar1bqMPwbdre9xa3Jgta95XlgjeQyjz1vI3d7IGtKkJROem8bFptbmpx3ZyL4ZbaWhHZRajVDwhHCcKNWSRZoSVShfPm99YZco3XjHpVhdq4NPUznQdtB3ZD9eNzdZqKIfpFNBJE60TcaZxhUsOq5fL8jdhuT590/I354KS0SQ4T76p9KZtSlriF+DD/+KwPmeCws/tr0b5AgMBAAECggEABpR1+S+NFHAu3u/fkQWaEvyVYkCrky4Bb9x1vbNP4Bc6k3wbWlBjvL0Qx14nDmHM1xFIt8VCh9eRczW2EzejbSyj82YHUBziWvQW3jDp0vy09D4h2qNLXaWOtCZot8T5RIYQboz2sdgeN+eJiciPz/oyIkbLILtCYT4f/2jcVHqFx+kVUXyzJRUv4jpX5nkjFT85MKDRXajmJqHmSW4eWmTwzoOYxudwGy6r929+zvRiw4xZp+YC+lhwvCPtzCU8lke/yQG6a8RWsh378v/KcPhuBvc/B+sO/71schNMJprKC6qUVsEwOM76toUKTvy30oJB5T+i8XYLUcJpy9RNgQKBgQDxFEOgQsomwrY6lMkNUG/B1wyNgVhcWUsMXqMsearX5n/QuHpKaOG082fGpgEt8+BQTriAgs2K/hpxkTbtBubaQvGsTQwi1XObg5D3UILUSYJBiwOTlAIm5KbGTdXbmTLfLMvd5FKt6yn7EH9Qn4rR8erb5ndIEjCRADiCr/O0SQKBgQDdwIoTrZlaggWxPAhkhj04nMPIG1yOvMk25mVRg32IXWj9APnLn2Fapp9asepAhfgvKZgH5sK0y4+UJv8NF6pWXatdHpnakgJZEAPG/0rfY40V4cMMwDLPpGwF56mWeiVFUbGlwYUo0eU8CY8EuSpr5p7GMoMAYqxsigL7BLGdMQKBgQDe8p6X1yycK/Xatz430euImBhDxRqyTOHazqqYtuwIPmJ15CU0K0qQzYlrbJoqpR8NJb/7GPx9TgGmhWUGTxuvPbnCXn6auEvxxfqKvSpAqLqNYsIr+PUEgvC488KTE1q4ifT/f+f2b0Sjqt4S8XiwL8nDE5+8RxYjAtFACviWAQKBgE+tau9/JOb8aQcxxuI3ya+ZxE8WZb9z3ei4CBet42EoDx05SIf9kIF99SwlWUIt4OsxSsssAzHrIn/dMy+FHVNC/NvMrwN2CxntQy4xdLmnj34ZTHg8ZwVs0tOcVbcX1GR/4hDo4+uy32cfGCBeV/vFNa+JXsC4s7OcM032dctBAoGBAJDtvSYWG0QhoU+B9d7e3RvIV97ZzV//vnxFR1GpSL+GrSq/axbgxNDwmLG7QYk+izuBCw97hrR852vt8vtmVD3qg4jmprMmCM6ksQyb3se7CpKzgn0Np4/8JI9n9ym2fSrWRu1Q5iZiYDgHZCDzBOKYcjhBeqnid37oykRU8bCg").unwrap();
    let key = signature::RsaKeyPair::from_pkcs8(&der).unwrap();
    let jwks = serde_json::json!({"keys":[{"kid":"one","kty":"RSA","alg":"RS256","use":"sig","n":"0NPPm4ZLIARglpfNh-SdRKMxEnp2P-rA4dy-MPmf-PJSZ7lwveQ8oz7LHj2Kyi3F11pZJFIbKYriOC3H1RIOO8MlUfE2MV1ofMUXdxvlNb7Is-R9jddWhkBCqPyDLvJeJ9X35OY-lN2q9W6jD8G3a3vcWtyYLWveV5YI3kMo89byN3eyBrSpCUTnpvGxabW5qcd2ci-GW2loR2UWo1Q8IRwnCjVkkWaElUoXz5vfWGXKN14x6VYXauDT1M50HbQd2Q_Xjc3WaiiH6RTQSROtE3GmcYVLDquXy_I3Ybk-fdPyN-eCktEkOE--qfSmbUpa4hfgw__isD5ngsLP7a9G-Q","e":"AQAB"}]});
    let sign = |claims: serde_json::Value, kid: &str| {
        let header = URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&serde_json::json!({"alg":"RS256","kid":kid})).unwrap());
        let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let message = format!("{header}.{body}");
        let mut sig = vec![0; key.public().modulus_len()];
        key.sign(
            &signature::RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            message.as_bytes(),
            &mut sig,
        )
        .unwrap();
        format!("{message}.{}", URL_SAFE_NO_PAD.encode(sig))
    };
    let claims = serde_json::json!({"iss":ISSUER,"aud":"client","exp":now()+300,"nonce":"nonce","sub":"subject"});
    let token = sign(claims.clone(), "one");
    assert_eq!(
        verify_id_token(&token, &jwks, "client", "nonce")
            .unwrap()
            .sub,
        "subject"
    );
    assert!(verify_id_token(&token, &jwks, "other", "nonce").is_err());
    assert!(verify_id_token(&token, &jwks, "client", "wrong").is_err());
    assert!(verify_id_token(&sign(claims.clone(), "other"), &jwks, "client", "nonce").is_err());
    let mut bad = claims.clone();
    bad["exp"] = serde_json::json!(0);
    assert!(verify_id_token(&sign(bad, "one"), &jwks, "client", "nonce").is_err());
    let mut bad = claims;
    bad["iss"] = serde_json::json!("https://evil.example");
    assert!(verify_id_token(&sign(bad, "one"), &jwks, "client", "nonce").is_err());
    let mut parts: Vec<_> = token.split('.').map(str::to_owned).collect();
    parts[1] = URL_SAFE_NO_PAD.encode(b"{}");
    assert!(verify_id_token(&parts.join("."), &jwks, "client", "nonce").is_err());
}

async fn mock_server(status: &str, body: &str) -> (String, tokio::task::JoinHandle<String>) {
    mock_server_before_response(status, body, || {}).await
}

async fn mock_server_before_response(
    status: &str,
    body: &str,
    before_response: impl FnOnce() + Send + 'static,
) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        let mut buf = [0; 2048];
        loop {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
            if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&data[..end]);
                let len = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if data.len() >= end + 4 + len {
                    break;
                }
            }
        }
        before_response();
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(data).unwrap()
    });
    (endpoint, task)
}

#[test]
fn refresh_saves_rotation_after_request_runtime_is_dropped() {
    let store = std::sync::Arc::new(crate::secrets::SessionSecretStore::new());
    let config = tempfile::tempdir().unwrap();
    save_credentials(store.as_ref(), &credentials()).unwrap();
    let server_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (started, received) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let timeout = Duration::from_secs(5);
    let (url, server) = server_runtime.block_on(mock_server_before_response(
        "200 OK",
        r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600}"#,
        move || {
            started.send(()).unwrap();
            wait.recv_timeout(timeout).unwrap();
        },
    ));
    let request = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let target = store.clone();
    let dir = config.path().to_owned();
    request.block_on(async move {
        tokio::select! {
            _ = run_refresh(async move { access_token_with(target.as_ref(), &url, &dir).await }) => panic!("refresh ended before response"),
            result = tokio::time::timeout(timeout, received) => result.unwrap().unwrap(),
        }
    });
    drop(request);
    release.send(()).unwrap();
    server_runtime.block_on(async {
        server.await.unwrap();
        // The refresh owns this lock through the final save.
        let _guard = tokio::time::timeout(timeout, lock_session(config.path()))
            .await
            .unwrap()
            .unwrap();
        let saved = load_credentials_fresh(store.as_ref()).unwrap().unwrap();
        assert!(
            saved.refresh_token.as_deref() == Some("rotated"),
            "rotation was not saved"
        );
    });
}

#[tokio::test]
async fn refresh_rotation_is_serialized() {
    let store = crate::secrets::SessionSecretStore::new();
    let config = tempfile::tempdir().unwrap();
    save_credentials(&store, &credentials()).unwrap();
    let (url, server) = mock_server(
        "200 OK",
        r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600}"#,
    )
    .await;
    let (a, b) = tokio::join!(
        access_token_with(&store, &url, config.path()),
        access_token_with(&store, &url, config.path())
    );
    assert_eq!(a.unwrap().0, "new");
    assert_eq!(b.unwrap().0, "new");
    assert!(server.await.unwrap().contains("refresh_token=refresh"));
    assert_eq!(
        load_credentials(&store)
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("rotated")
    );
}

#[tokio::test]
async fn refresh_terminal_errors_clear_session_and_server_errors_preserve_it() {
    for code in [
        "invalid_grant",
        "invalid_token",
        "invalid_refresh_token",
        "token_expired",
        "refresh_token_invalidated",
        "refresh_token_expired",
        "refresh_token_revoked",
        "refresh_token_reused",
    ] {
        let store = crate::secrets::SessionSecretStore::new();
        let config = tempfile::tempdir().unwrap();
        save_credentials(&store, &credentials()).unwrap();
        let (url, server) =
            mock_server("400 Bad Request", &format!(r#"{{"error":"{code}"}}"#)).await;
        assert!(
            access_token_with(&store, &url, config.path())
                .await
                .unwrap_err()
                .contains("sign in again")
        );
        server.await.unwrap();
        assert!(load_credentials(&store).unwrap().is_none());
    }
    let store = crate::secrets::SessionSecretStore::new();
    let config = tempfile::tempdir().unwrap();
    save_credentials(&store, &credentials()).unwrap();
    let (url, server) = mock_server("503 Service Unavailable", "{}").await;
    assert!(
        access_token_with(&store, &url, config.path())
            .await
            .is_err()
    );
    server.await.unwrap();
    assert_eq!(
        load_credentials(&store)
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("refresh")
    );
}

#[tokio::test]
async fn identity_without_offline_grant_remains_signed_in_but_cannot_infer() {
    let store = crate::secrets::SessionSecretStore::new();
    let config = tempfile::tempdir().unwrap();
    let mut c = credentials();
    c.refresh_token = None;
    c.scopes = vec!["openid".into(), "chatgpt.tokens.use.direct".into()];
    save_credentials(&store, &c).unwrap();
    let loaded = load_credentials(&store).unwrap().unwrap();
    let status = status_for(&Registration::default(), Some(&loaded));
    assert!(status.signed_in);
    assert!(!status.plan_allowed);
    assert!(
        access_token_with(&store, "http://127.0.0.1:1", config.path())
            .await
            .is_err()
    );
    assert!(load_credentials(&store).unwrap().is_some());
}

#[tokio::test]
async fn callback_accepts_split_request_line() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { listen_callback(listener, "s", None).await });
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(b"GET /auth/call").await.unwrap();
    tokio::task::yield_now().await;
    stream
        .write_all(b"back?state=s&code=c&client_id=issued HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(
        server.await.unwrap().unwrap(),
        ("c".into(), "issued".into())
    );
}

#[tokio::test]
async fn refresh_across_independent_callers_reuses_the_rotated_session() {
    let store = crate::secrets::SessionSecretStore::new();
    let config = tempfile::tempdir().unwrap();
    save_credentials(&store, &credentials()).unwrap();
    let (url, server) = mock_server(
        "200 OK",
        r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600}"#,
    )
    .await;
    let (a, b) = tokio::join!(
        access_token_with(&store, &url, config.path()),
        access_token_with(&store, &url, config.path())
    );
    assert_eq!(a.unwrap().0, "new");
    assert_eq!(b.unwrap().0, "new");
    assert!(server.await.unwrap().contains("refresh_token=refresh"));
}

#[derive(Default)]
struct LimitedStore {
    inner: crate::secrets::SessionSecretStore,
    remaining_writes: std::sync::Mutex<Option<usize>>,
}

impl SecretStore for LimitedStore {
    fn save_secret(&self, key: &str, value: &str) -> Result<(), String> {
        if value.encode_utf16().count() * 2 >= 2560 {
            return Err("password exceeds fixture limit".into());
        }
        if let Some(remaining) = self.remaining_writes.lock().unwrap().as_mut() {
            *remaining = remaining.checked_sub(1).ok_or("injected storage failure")?;
        }
        self.inner.save_secret(key, value)
    }
    fn read_secret(&self, key: &str) -> Result<Option<String>, String> {
        self.inner.read_secret(key)
    }
    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.inner.delete_secret(key)
    }
}

#[test]
fn large_credential_rotation_publishes_only_complete_generations() {
    let store = LimitedStore::default();
    let mut c = credentials();
    c.id_token = "i".repeat(2400);
    c.access_token = "a".repeat(2800);
    c.refresh_token = Some("r".repeat(800));
    c.email = Some("テスト@example.test".into());
    save_credentials(&store, &c).unwrap();
    let original = serde_json::to_value(&c).unwrap();
    let read = || serde_json::to_value(load_credentials(&store).unwrap().unwrap()).unwrap();
    assert!(read() == original);
    c.refresh_token = Some("n".repeat(2000));
    *store.remaining_writes.lock().unwrap() = Some(1);
    assert!(save_credentials(&store, &c).is_err());
    assert!(read() == original);
    *store.remaining_writes.lock().unwrap() = None;
    save_credentials(&store, &c).unwrap();
    assert!(read() == serde_json::to_value(&c).unwrap());
}

#[tokio::test]
async fn callback_ignores_a_connection_closed_before_the_request_line() {
    use tokio::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let first = TcpStream::connect(addr).await.unwrap();
    drop(first);
    let mut browser = TcpStream::connect(addr).await.unwrap();
    browser.write_all(b"GET /auth/callback?state=s&code=c&client_id=issued HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), listen_callback(listener, "s", None))
        .await
        .unwrap();
    assert_eq!(result.unwrap(), ("c".into(), "issued".into()));
}

#[tokio::test]
async fn invalid_grant_does_not_delete_a_replaced_refresh_token() {
    let store = std::sync::Arc::new(crate::secrets::SessionSecretStore::new());
    let config = tempfile::tempdir().unwrap();
    save_credentials(store.as_ref(), &credentials()).unwrap();
    let replacement_store = store.clone();
    let (url, server) = mock_server_before_response(
        "400 Bad Request",
        r#"{"error":"invalid_grant"}"#,
        move || {
            // Model an older process that still writes the legacy format
            // without acquiring the session lock.
            let mut next = credentials();
            next.refresh_token = Some("rotated".into());
            next.access_token = "new".into();
            next.expiry = now() + 3600;
            replacement_store
                .save_secret(KEY, &serde_json::to_string(&next).unwrap())
                .unwrap();
        },
    )
    .await;
    assert_eq!(
        access_token_with(store.as_ref(), &url, config.path())
            .await
            .unwrap()
            .0,
        "new"
    );
    assert!(server.await.unwrap().contains("refresh_token=refresh"));
    assert_eq!(
        load_credentials(store.as_ref())
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("rotated")
    );
}

impl SecretStore for std::sync::Arc<crate::secrets::SessionSecretStore> {
    fn save_secret(&self, key: &str, value: &str) -> Result<(), String> {
        self.as_ref().save_secret(key, value)
    }
    fn read_secret(&self, key: &str) -> Result<Option<String>, String> {
        self.as_ref().read_secret(key)
    }
    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.as_ref().delete_secret(key)
    }
}

#[tokio::test]
async fn invalid_grant_preserves_a_legacy_login_after_bundle_migration() {
    let config = tempfile::tempdir().unwrap();
    let raw = std::sync::Arc::new(crate::secrets::SessionSecretStore::new());
    let store = crate::secrets::bundled_store_for_test(raw.clone(), config.path().into());
    save_credentials(raw.as_ref(), &credentials()).unwrap();
    assert_eq!(
        load_credentials(&store)
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("refresh")
    );
    assert!(raw.read_secret(KEY).unwrap().is_none());

    let old_app = raw.clone();
    let (url, server) = mock_server_before_response(
        "400 Bad Request",
        r#"{"error":"invalid_grant"}"#,
        move || {
            let mut next = credentials();
            next.refresh_token = Some("replacement".into());
            next.access_token = "replacement-access".into();
            next.expiry = now() + 3600;
            // Old app publishes a generation without the bundle or cache revision.
            save_credentials(old_app.as_ref(), &next).unwrap();
        },
    )
    .await;
    let result = access_token_with(&store, &url, config.path()).await;
    assert!(server.await.unwrap().contains("refresh_token=refresh"));
    assert_eq!(result.unwrap().0, "replacement-access");
    let reopened = crate::secrets::bundled_store_for_test(raw.clone(), config.path().into());
    assert_eq!(
        load_credentials(&reopened)
            .unwrap()
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("replacement")
    );
}

#[tokio::test]
async fn session_lock_excludes_a_separate_process() {
    const CHILD_DIR: &str = "FLOAT_TEST_CHATGPT_SESSION_LOCK_CHILD";
    if let Some(config) = std::env::var_os(CHILD_DIR) {
        let config = PathBuf::from(config);
        let result = tokio::time::timeout(Duration::from_millis(150), lock_session(&config)).await;
        assert!(
            result.is_err(),
            "child acquired the lease while the parent held it"
        );
        return;
    }
    let config = tempfile::tempdir().unwrap();
    let held = lock_session(config.path()).await.unwrap();
    let status = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "chatgpt_auth::tests::session_lock_excludes_a_separate_process",
            ])
            .env(CHILD_DIR, config.path())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(status.success());
    drop(held);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), lock_session(config.path()))
            .await
            .unwrap()
            .is_ok()
    );
}

#[test]
fn sign_in_started_before_a_sign_out_cannot_save() {
    let config = tempfile::tempdir().unwrap();
    let started = sign_out_epoch(config.path()).unwrap();
    assert_eq!(started, 0);
    ensure_not_signed_out_since(config.path(), started).unwrap();
    // Another process signs out while the browser is still open.
    bump_sign_out_epoch(config.path()).unwrap();
    assert_eq!(
        ensure_not_signed_out_since(config.path(), started).unwrap_err(),
        "ChatGPT sign-in cancelled"
    );
    // A sign-in that starts after the sign-out may still complete.
    let restarted = sign_out_epoch(config.path()).unwrap();
    assert_eq!(restarted, 1);
    ensure_not_signed_out_since(config.path(), restarted).unwrap();
}
