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
        stream.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(data).unwrap()
    });
    (endpoint, task)
}

#[tokio::test]
async fn refresh_rotation_is_serialized() {
    let store = crate::secrets::SessionSecretStore::new();
    let lock = tokio::sync::Mutex::new(());
    save_credentials(&store, &credentials()).unwrap();
    let (url, server) = mock_server(
        "200 OK",
        r#"{"access_token":"new","refresh_token":"rotated","expires_in":3600}"#,
    )
    .await;
    let (a, b) = tokio::join!(
        access_token_with(&store, &url, &lock),
        access_token_with(&store, &url, &lock)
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
        let lock = tokio::sync::Mutex::new(());
        save_credentials(&store, &credentials()).unwrap();
        let (url, server) =
            mock_server("400 Bad Request", &format!(r#"{{"error":"{code}"}}"#)).await;
        assert!(
            access_token_with(&store, &url, &lock)
                .await
                .unwrap_err()
                .contains("sign in again")
        );
        server.await.unwrap();
        assert!(load_credentials(&store).unwrap().is_none());
    }
    let store = crate::secrets::SessionSecretStore::new();
    let lock = tokio::sync::Mutex::new(());
    save_credentials(&store, &credentials()).unwrap();
    let (url, server) = mock_server("503 Service Unavailable", "{}").await;
    assert!(access_token_with(&store, &url, &lock).await.is_err());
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
    let lock = tokio::sync::Mutex::new(());
    let mut c = credentials();
    c.refresh_token = None;
    c.scopes = vec!["openid".into(), "chatgpt.tokens.use.direct".into()];
    save_credentials(&store, &c).unwrap();
    let loaded = load_credentials(&store).unwrap().unwrap();
    let status = status_for(&Registration::default(), Some(&loaded));
    assert!(status.signed_in);
    assert!(!status.plan_allowed);
    assert!(
        access_token_with(&store, "http://127.0.0.1:1", &lock)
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
