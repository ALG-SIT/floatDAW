//! ChatGPT plan OAuth session and protected credential storage.
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::secrets::{RedactedSecret, SecretStore, keychain_store as store};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const KEY: &str = "chatgpt_plan_session";
static ATTEMPT: OnceLock<Mutex<Option<CancellationToken>>> = OnceLock::new();

/// Public, token-free account status.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatgptPlanStatus {
    /// Whether credentials are present.
    pub signed_in: bool,
    /// The verified account email, if available.
    pub email: Option<String>,
    /// Whether the grant includes ChatGPT plan access.
    pub plan_allowed: bool,
    /// Whether the welcome message has been acknowledged.
    pub welcome_shown: bool,
}
/// Result of signing out locally and attempting remote revocation.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignOutResult {
    /// Whether the server confirmed revocation.
    pub remote_revocation_confirmed: bool,
}
#[derive(Default, Serialize, Deserialize)]
struct Registration {
    host_id: String,
    client_id: Option<String>,
    sub: Option<String>,
    welcome_shown: bool,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Credentials {
    email: Option<String>,
    sub: String,
    client_id: String,
    id_token: String,
    access_token: String,
    refresh_token: Option<String>,
    expiry: u64,
    scopes: Vec<String>,
    saved_at: u64,
}
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
}
#[derive(Deserialize)]
struct Discovery {
    jwks_uri: String,
    revocation_endpoint: String,
}
#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: serde_json::Value,
    exp: u64,
    nonce: String,
    sub: String,
    email: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
// keyring's Windows set_password limit is 2560 UTF-16 bytes. Base64
// makes each 1200-character chunk exactly 2400 UTF-16 bytes or smaller.
const CHUNK_SIZE: usize = 1200;
const MAX_CHUNKS: usize = 1024;
const MANIFEST_PREFIX: &str = "v1:";

#[derive(Deserialize, Serialize)]
struct CredentialGeneration {
    generation: uuid::Uuid,
    chunks: usize,
}

impl CredentialGeneration {
    fn parse(value: &str) -> Result<Option<Self>, String> {
        let Some(manifest) = value.strip_prefix(MANIFEST_PREFIX) else {
            return Ok(None); // Legacy single-entry JSON.
        };
        let generation: Self =
            serde_json::from_str(manifest).map_err(|_| "Invalid ChatGPT credential manifest")?;
        if !(1..=MAX_CHUNKS).contains(&generation.chunks) {
            return Err("Invalid ChatGPT credential manifest".into());
        }
        Ok(Some(generation))
    }

    fn key(&self, index: usize) -> String {
        format!("{KEY}:{}:{index}", self.generation)
    }

    fn delete_chunks(&self, s: &dyn SecretStore, count: usize) -> Result<(), String> {
        let mut result = Ok(());
        for index in 0..count {
            if s.delete_secret(&self.key(index)).is_err() {
                result = Err("Could not delete ChatGPT credentials".into());
            }
        }
        result
    }
}

fn read_credential_entry(s: &dyn SecretStore, key: &str) -> Result<Option<String>, String> {
    s.read_secret(key)
        .map_err(|_| "Could not read ChatGPT credentials".into())
}

fn load_credentials(s: &dyn SecretStore) -> Result<Option<Credentials>, String> {
    decode_credentials(s, read_credential_entry(s, KEY)?)
}

fn load_credentials_fresh(s: &dyn SecretStore) -> Result<Option<Credentials>, String> {
    let value = s
        .read_secret_fresh(KEY)
        .map_err(|_| "Could not read ChatGPT credentials")?;
    decode_credentials(s, value)
}

fn decode_credentials(
    s: &dyn SecretStore,
    value: Option<String>,
) -> Result<Option<Credentials>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let invalid = |_| "Invalid stored ChatGPT credentials".to_owned();
    if let Some(manifest) = CredentialGeneration::parse(&value)? {
        let mut encoded = String::with_capacity(manifest.chunks * CHUNK_SIZE);
        for index in 0..manifest.chunks {
            let chunk = read_credential_entry(s, &manifest.key(index))?
                .filter(|chunk| !chunk.is_empty() && chunk.len() <= CHUNK_SIZE)
                .ok_or("Incomplete stored ChatGPT credentials")?;
            encoded.push_str(&chunk);
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "Invalid stored ChatGPT credentials")?;
        serde_json::from_slice(&decoded).map(Some).map_err(invalid)
    } else {
        serde_json::from_str(&value).map(Some).map_err(invalid)
    }
}

// All production reads and writes are under the same session lock. Publish
// the manifest last, so even a partially written generation is never read.
fn save_credentials(s: &dyn SecretStore, c: &Credentials) -> Result<(), String> {
    let previous = match read_credential_entry(s, KEY)? {
        Some(value) => CredentialGeneration::parse(&value)?,
        None => None,
    };
    let json = serde_json::to_vec(c).map_err(|_| "Could not encode ChatGPT credentials")?;
    if s.supports_large_values() {
        let value =
            std::str::from_utf8(&json).map_err(|_| "Could not encode ChatGPT credentials")?;
        s.save_secret(KEY, value)
            .map_err(|_| "Could not save ChatGPT credentials")?;
        if let Some(previous) = previous {
            let _ = previous.delete_chunks(s, previous.chunks);
        }
        return Ok(());
    }
    let encoded = URL_SAFE_NO_PAD.encode(json);
    let next = CredentialGeneration {
        generation: uuid::Uuid::new_v4(),
        chunks: encoded.len().div_ceil(CHUNK_SIZE),
    };
    if next.chunks > MAX_CHUNKS {
        return Err("ChatGPT credentials exceed storage limit".into());
    }
    let manifest = format!(
        "{MANIFEST_PREFIX}{}",
        serde_json::to_string(&next).map_err(|_| "Could not encode ChatGPT credential manifest")?
    );
    let mut written = 0;
    let publish = (|| {
        for chunk in encoded.as_bytes().chunks(CHUNK_SIZE) {
            // The base64 encoder emits only ASCII.
            let chunk =
                std::str::from_utf8(chunk).map_err(|_| "Could not encode ChatGPT credentials")?;
            s.save_secret(&next.key(written), chunk)
                .map_err(|_| "Could not save ChatGPT credentials")?;
            written += 1;
        }
        s.save_secret(KEY, &manifest)
            .map_err(|_| "Could not publish ChatGPT credentials")
    })();
    if let Err(e) = publish {
        let _ = next.delete_chunks(s, written);
        return Err(e.into());
    }
    if let Some(previous) = previous {
        // The new generation is already committed. Cleanup cannot roll it back.
        let _ = previous.delete_chunks(s, previous.chunks);
    }
    Ok(())
}

fn delete_credentials(s: &dyn SecretStore) -> Result<(), String> {
    let Some(value) = read_credential_entry(s, KEY)? else {
        return Ok(());
    };
    if let Some(manifest) = CredentialGeneration::parse(&value)? {
        manifest.delete_chunks(s, manifest.chunks)?;
    }
    s.delete_secret(KEY)
        .map_err(|_| "Could not delete ChatGPT credentials".into())
}

fn session_config_dir() -> PathBuf {
    // FLOAT_CONFIG_DIR isolates settings/registration but does not change the
    // per-user Keychain entry. Every caller of that entry needs the same lock.
    crate::headless::default_config_dir()
}

// Sign-out in any process bumps this counter while holding the session lock.
// A sign-in that started before the bump must not save credentials afterwards,
// even though it released the lock while the browser was open.
const SIGN_OUT_EPOCH_FILE: &str = ".chatgpt-plan-sign-out-epoch";

fn sign_out_epoch(config_dir: &Path) -> Result<u64, String> {
    match std::fs::read_to_string(config_dir.join(SIGN_OUT_EPOCH_FILE)) {
        Ok(text) => text
            .trim()
            .parse()
            .map_err(|_| "Invalid ChatGPT sign-out marker".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(_) => Err("Could not read ChatGPT sign-out marker".into()),
    }
}

/// Call only while holding the session lock.
fn bump_sign_out_epoch(config_dir: &Path) -> Result<(), String> {
    let next = sign_out_epoch(config_dir)?.wrapping_add(1);
    std::fs::create_dir_all(config_dir)
        .map_err(|_| "Could not create ChatGPT session directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(config_dir)
        .map_err(|_| "Could not record ChatGPT sign-out")?;
    std::io::Write::write_all(&mut temp, next.to_string().as_bytes())
        .map_err(|_| "Could not record ChatGPT sign-out")?;
    temp.persist(config_dir.join(SIGN_OUT_EPOCH_FILE))
        .map_err(|_| "Could not record ChatGPT sign-out")?;
    Ok(())
}

/// Call only while holding the session lock.
fn ensure_not_signed_out_since(config_dir: &Path, started: u64) -> Result<(), String> {
    if sign_out_epoch(config_dir)? != started {
        return Err("ChatGPT sign-in cancelled".into());
    }
    Ok(())
}

async fn lock_session(config_dir: &Path) -> Result<File, String> {
    std::fs::create_dir_all(config_dir)
        .map_err(|_| "Could not create ChatGPT session directory")?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(config_dir.join(".chatgpt-plan-session.lock"))
        .map_err(|_| "Could not open ChatGPT session lock")?;
    // Never unlink the lock file: existing file handles must keep contending
    // for the same inode. Drop releases the lease even on cancellation.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(TryLockError::WouldBlock) => return Err("ChatGPT session is busy".into()),
            Err(TryLockError::Error(_)) => return Err("Could not lock ChatGPT session".into()),
        }
    }
}
fn registration_path() -> std::path::PathBuf {
    crate::headless::config_dir().join("chatgpt-plan-registration.json")
}
fn load_registration() -> Result<Registration, String> {
    match std::fs::read(registration_path()) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| "Invalid ChatGPT registration".into())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registration::default()),
        Err(_) => Err("Could not read ChatGPT registration".into()),
    }
}
fn save_registration(r: &Registration) -> Result<(), String> {
    let path = registration_path();
    let parent = path.parent().ok_or("Invalid configuration directory")?;
    std::fs::create_dir_all(parent).map_err(|_| "Could not create configuration directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "Could not save ChatGPT registration")?;
    serde_json::to_writer(&mut temp, r).map_err(|_| "Could not save ChatGPT registration")?;
    temp.persist(path)
        .map_err(|_| "Could not save ChatGPT registration")?;
    Ok(())
}
fn status_for(r: &Registration, c: Option<&Credentials>) -> ChatgptPlanStatus {
    ChatgptPlanStatus {
        signed_in: c.is_some(),
        email: c.and_then(|x| x.email.clone()),
        plan_allowed: c.is_some_and(plan_allowed),
        welcome_shown: r.welcome_shown,
    }
}
fn plan_allowed(c: &Credentials) -> bool {
    c.refresh_token
        .as_ref()
        .is_some_and(|token| !token.is_empty())
        && c.scopes.iter().any(|scope| scope == "offline_access")
        && c.scopes
            .iter()
            .any(|scope| scope == "chatgpt.tokens.use.direct")
}
/// Return the current token-free status.
pub async fn status() -> Result<ChatgptPlanStatus, String> {
    let _guard = lock_session(&session_config_dir()).await?;
    Ok(status_for(
        &load_registration()?,
        load_credentials(store())?.as_ref(),
    ))
}
fn random_urlsafe() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not generate OAuth randomness")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn authorize_url(
    r: &Registration,
    c: Option<&Credentials>,
    redirect: &str,
    state: &str,
    nonce: &str,
    verifier: &str,
    reconsent: bool,
) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(&format!("{ISSUER}/api/accounts/authorize"))
        .map_err(|_| "Invalid authorization endpoint")?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    {
        let mut q = url.query_pairs_mut();
        q.append_pair(
            "client_id",
            r.client_id.as_deref().unwrap_or("dynamic_agent_client"),
        );
        if r.client_id.is_none() {
            q.append_pair("agent_name_hint", "Float DAW");
        }
        q.append_pair("ext_agent_host_id", &r.host_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect)
            .append_pair("scope", SCOPES)
            .append_pair("resource", RESOURCE)
            .append_pair("state", state)
            .append_pair("nonce", nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if let Some(c) = c {
            q.append_pair("id_token_hint", &c.id_token);
        }
        if reconsent {
            q.append_pair("prompt", "consent");
        }
    }
    Ok(url)
}
fn callback(query: &str, state: &str, existing: Option<&str>) -> Result<(String, String), String> {
    let params: HashMap<_, _> = reqwest::Url::parse(&format!("http://127.0.0.1/?{query}"))
        .map_err(|_| "Invalid OAuth callback")?
        .query_pairs()
        .into_owned()
        .collect();
    if params.get("state").map(String::as_str) != Some(state) {
        return Err("OAuth state mismatch".into());
    }
    if params.contains_key("error") {
        return Err("ChatGPT authorization was denied".into());
    }
    let issued = params
        .get("client_id")
        .filter(|s| !s.is_empty())
        .map(String::as_str);
    let client = match (existing, issued) {
        (Some(a), Some(b)) if a != b => return Err("OAuth client mismatch".into()),
        (Some(a), _) => a,
        (None, Some(b)) if b != "dynamic_agent_client" => b,
        _ => return Err("ChatGPT registration incomplete".into()),
    };
    let code = params
        .get("code")
        .filter(|s| !s.is_empty())
        .ok_or("OAuth code missing")?;
    Ok((code.clone(), client.to_owned()))
}
async fn discovery(client: &reqwest::Client) -> Result<Discovery, String> {
    let d: Discovery = client
        .get(format!("{ISSUER}/.well-known/openid-configuration"))
        .send()
        .await
        .map_err(|_| "Could not retrieve OpenID configuration")?
        .error_for_status()
        .map_err(|_| "Could not retrieve OpenID configuration")?
        .json()
        .await
        .map_err(|_| "Invalid OpenID configuration")?;
    for endpoint in [&d.jwks_uri, &d.revocation_endpoint] {
        let u = reqwest::Url::parse(endpoint).map_err(|_| "Invalid OpenID endpoint")?;
        if u.scheme() != "https"
            || u.host_str() != Some("auth.openai.com")
            || u.port().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err("Invalid OpenID endpoint".into());
        }
    }
    Ok(d)
}
fn verify_id_token(
    token: &str,
    jwks: &serde_json::Value,
    client_id: &str,
    nonce: &str,
) -> Result<Claims, String> {
    let invalid = || "Invalid ChatGPT ID token".to_string();
    let parts: Vec<_> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(invalid());
    }
    let header: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    if header["alg"] != "RS256" {
        return Err(invalid());
    }
    let kid = header["kid"].as_str().ok_or_else(invalid)?;
    let key = jwks["keys"]
        .as_array()
        .and_then(|keys| {
            keys.iter().find(|k| {
                k["kid"] == kid
                    && k["kty"] == "RSA"
                    && (k.get("alg").is_none() || k["alg"] == "RS256")
                    && (k.get("use").is_none() || k["use"] == "sig")
            })
        })
        .ok_or_else(invalid)?;
    let n = URL_SAFE_NO_PAD
        .decode(key["n"].as_str().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let e = URL_SAFE_NO_PAD
        .decode(key["e"].as_str().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let sig = URL_SAFE_NO_PAD.decode(parts[2]).map_err(|_| invalid())?;
    signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &sig,
        )
        .map_err(|_| invalid())?;
    let claims: Claims =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    let aud = claims.aud.as_str() == Some(client_id)
        || claims
            .aud
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(client_id)));
    if claims.iss != ISSUER
        || !aud
        || claims.exp <= now()
        || claims.nonce != nonce
        || claims.sub.is_empty()
    {
        return Err(invalid());
    }
    Ok(claims)
}
async fn listen_callback(
    listener: tokio::net::TcpListener,
    state: &str,
    existing: Option<&str>,
) -> Result<(String, String), String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| "OAuth listener failed")?;
        let mut buf = Vec::with_capacity(1024);
        let read = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if buf.windows(2).any(|w| w == b"\r\n") {
                    return Ok(());
                }
                if buf.len() >= 8192 {
                    return Err("OAuth callback too large");
                }
                let mut chunk = [0u8; 1024];
                let n = stream
                    .read(&mut chunk[..(8192 - buf.len()).min(1024)])
                    .await
                    .map_err(|_| "OAuth callback failed")?;
                if n == 0 {
                    return Err("OAuth callback failed");
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        })
        .await;
        if !matches!(read, Ok(Ok(()))) {
            continue; // A dropped or stalled connection is not an OAuth result.
        }
        let request = std::str::from_utf8(&buf).unwrap_or("");
        let target = request
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("");
        if let Some(query) = target.strip_prefix("/auth/callback?") {
            let result = callback(query, state, existing);
            let body = "Return to Float DAW.";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
            return result;
        }
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
    }
}
fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "Could not open system browser")?;
    Ok(())
}
/// Start OAuth and wait for its validated callback. Cancel using `cancel_sign_in`.
pub async fn sign_in(reconsent: bool) -> Result<ChatgptPlanStatus, String> {
    let cancel = CancellationToken::new();
    {
        let mut slot = ATTEMPT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| "OAuth state unavailable")?;
        if slot.is_some() {
            return Err("ChatGPT sign-in already in progress".into());
        }
        *slot = Some(cancel.clone());
    }
    let result = sign_in_inner(reconsent, cancel).await;
    if let Ok(mut slot) = ATTEMPT.get_or_init(|| Mutex::new(None)).lock() {
        *slot = None;
    }
    result
}
async fn sign_in_inner(
    reconsent: bool,
    cancel: CancellationToken,
) -> Result<ChatgptPlanStatus, String> {
    let config_dir = session_config_dir();
    let guard = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err("ChatGPT sign-in cancelled".into()),
        guard = lock_session(&config_dir) => guard?,
    };
    let mut r = load_registration()?;
    if r.host_id.is_empty() {
        r.host_id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        save_registration(&r)?;
    }
    let s = store();
    let old = decode_credentials(
        s,
        s.retry_read_secret(KEY)
            .map_err(|_| "Could not read ChatGPT credentials")?,
    )?;
    let started_epoch = sign_out_epoch(&config_dir)?;
    drop(guard);
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:1455").await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|_| "Could not start OAuth listener")?
        }
        Err(_) => return Err("Could not start OAuth listener".into()),
    };
    let redirect = format!(
        "http://127.0.0.1:{}/auth/callback",
        listener
            .local_addr()
            .map_err(|_| "OAuth listener failed")?
            .port()
    );
    let state = random_urlsafe()?;
    let nonce = random_urlsafe()?;
    let verifier = random_urlsafe()?;
    let url = authorize_url(
        &r,
        old.as_ref(),
        &redirect,
        &state,
        &nonce,
        &verifier,
        reconsent,
    )?;
    open_browser(url.as_str())?;
    let (code, client_id) = tokio::select! { _ = cancel.cancelled() => return Err("ChatGPT sign-in cancelled".into()), result = tokio::time::timeout(Duration::from_secs(300), listen_callback(listener, &state, r.client_id.as_deref())) => result.map_err(|_| "ChatGPT sign-in timed out")?? };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "Could not create authentication client")?;
    let exchange = async {
        let t: TokenResponse = client
            .post(format!("{ISSUER}/api/accounts/oauth/token"))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", &code),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect),
                ("resource", RESOURCE),
            ])
            .send()
            .await
            .map_err(|_| "ChatGPT token exchange failed")?
            .error_for_status()
            .map_err(|_| "ChatGPT token exchange failed")?
            .json()
            .await
            .map_err(|_| "Invalid ChatGPT token response")?;
        let id_token = t.id_token.ok_or("ChatGPT ID token missing")?;
        let d = discovery(&client).await?;
        let jwks: serde_json::Value = client
            .get(&d.jwks_uri)
            .send()
            .await
            .map_err(|_| "Could not retrieve signing keys")?
            .error_for_status()
            .map_err(|_| "Could not retrieve signing keys")?
            .json()
            .await
            .map_err(|_| "Invalid signing keys")?;
        let claims = verify_id_token(&id_token, &jwks, &client_id, &nonce)?;
        if r.sub.as_ref().is_some_and(|sub| sub != &claims.sub) {
            return Err("ChatGPT account mismatch".into());
        }
        let timestamp = now();
        let c = Credentials {
            email: claims.email,
            sub: claims.sub,
            client_id: client_id.clone(),
            id_token,
            access_token: t.access_token,
            refresh_token: t.refresh_token.filter(|token| !token.is_empty()),
            expiry: timestamp.saturating_add(t.expires_in),
            scopes: t
                .scope
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
            saved_at: timestamp,
        };
        Ok::<_, String>(c)
    };
    let c = tokio::select! { _ = cancel.cancelled() => return Err("ChatGPT sign-in cancelled".into()), result = exchange => result? };
    let _guard = lock_session(&config_dir).await?;
    if cancel.is_cancelled() {
        return Err("ChatGPT sign-in cancelled".into());
    }
    ensure_not_signed_out_since(&config_dir, started_epoch)?;
    r.welcome_shown = load_registration()?.welcome_shown;
    r.client_id = Some(client_id);
    r.sub = Some(c.sub.clone());
    save_registration(&r)?;
    save_credentials(store(), &c)?;
    Ok(status_for(&r, Some(&c)))
}
/// Cancel an active sign-in. Returns whether an attempt was active.
pub fn cancel_sign_in() -> bool {
    if let Ok(slot) = ATTEMPT.get_or_init(|| Mutex::new(None)).lock()
        && let Some(token) = slot.as_ref()
    {
        token.cancel();
        return true;
    }
    false
}
/// Record that the welcome dialog was acknowledged.
pub async fn acknowledge_welcome() -> Result<(), String> {
    let _guard = lock_session(&session_config_dir()).await?;
    let mut r = load_registration()?;
    r.welcome_shown = true;
    save_registration(&r)
}
/// Revoke the renewable session and erase local credentials.
pub async fn sign_out() -> Result<SignOutResult, String> {
    cancel_sign_in();
    let config_dir = session_config_dir();
    let _guard = lock_session(&config_dir).await?;
    // Record the sign-out first so a sign-in still open in another process
    // cannot save credentials after they are erased here.
    bump_sign_out_epoch(&config_dir)?;
    let s = store();
    let loaded = s
        .retry_read_secret(KEY)
        .map_err(|_| "Could not read ChatGPT credentials".to_owned())
        .and_then(|value| decode_credentials(s, value));
    let mut confirmed = matches!(&loaded, Ok(None));
    // A partial local record can still be erased; it cannot be revoked.
    let c = loaded.ok().flatten();
    if let Some(c) = c
        && let Some(refresh_token) = c.refresh_token.as_deref().filter(|token| !token.is_empty())
        && let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
        && let Ok(d) = discovery(&client).await
    {
        for attempt in 0..3 {
            let result = client
                .post(&d.revocation_endpoint)
                .form(&[
                    ("token", refresh_token),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", c.client_id.as_str()),
                ])
                .send()
                .await;
            if result.as_ref().is_ok_and(|r| r.status().as_u16() == 200) {
                confirmed = true;
                break;
            }
            if result.as_ref().is_ok_and(|r| !r.status().is_server_error()) {
                break;
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(200 * (1 << attempt))).await;
            }
        }
    }
    delete_credentials(s)?;
    Ok(SignOutResult {
        remote_revocation_confirmed: confirmed,
    })
}
/// Return an access token, refreshing it when close to expiry.
pub async fn access_token() -> Result<RedactedSecret, String> {
    // A provider request can be dropped when the user stops generation. Once
    // renewal starts, finish the rotation and save it on the shared runtime,
    // independently of the request (including automation's short-lived runtimes).
    run_refresh(async {
        access_token_with(
            store(),
            &format!("{ISSUER}/api/accounts/oauth/token"),
            &session_config_dir(),
        )
        .await
    })
    .await
}

async fn run_refresh(
    refresh: impl std::future::Future<Output = Result<RedactedSecret, String>> + Send + 'static,
) -> Result<RedactedSecret, String> {
    // Keep the worker alive across automation requests, independently of ACP.
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    let runtime = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|_| "ChatGPT session refresh was interrupted".to_owned())?;
    runtime
        .spawn(refresh)
        .await
        .map_err(|_| "ChatGPT session refresh was interrupted".to_owned())?
}

async fn access_token_with(
    s: &dyn SecretStore,
    endpoint: &str,
    config_dir: &Path,
) -> Result<RedactedSecret, String> {
    let _guard = lock_session(config_dir).await?;
    let mut c = load_credentials(s)?.ok_or("Sign in to ChatGPT first")?;
    if !plan_allowed(&c) {
        return Err("ChatGPT plan permission is required".into());
    }
    if c.expiry <= now().saturating_add(60) {
        // Recheck under the session lock, including changes by older builds
        // that do not publish a cache revision.
        c = load_credentials_fresh(s)?.ok_or("Sign in to ChatGPT first")?;
        if !plan_allowed(&c) {
            return Err("ChatGPT plan permission is required".into());
        }
        if c.expiry > now().saturating_add(60) {
            return Ok(RedactedSecret(c.access_token));
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Could not create authentication client")?;
        let response = client
            .post(endpoint)
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", c.client_id.as_str()),
                (
                    "refresh_token",
                    c.refresh_token.as_deref().unwrap_or_default(),
                ),
                ("resource", RESOURCE),
            ])
            .send()
            .await
            .map_err(|_| "ChatGPT token refresh failed")?;
        if !response.status().is_success() {
            let status = response.status();
            if status.is_client_error() {
                let body: serde_json::Value = response.json().await.unwrap_or_default();
                if body.get("error").and_then(|x| x.as_str()) == Some("invalid_client") {
                    return Err("ChatGPT client configuration is invalid".into());
                }
                if matches!(
                    body.get("error").and_then(|x| x.as_str()),
                    Some(
                        "invalid_grant"
                            | "invalid_token"
                            | "invalid_refresh_token"
                            | "token_expired"
                            | "refresh_token_invalidated"
                            | "refresh_token_expired"
                            | "refresh_token_revoked"
                            | "refresh_token_reused"
                    )
                ) {
                    // Recheck before deleting in case an older process that
                    // does not take the file lock has since replaced the grant.
                    if let Some(latest) = load_credentials_fresh(s)? {
                        if latest != c {
                            if plan_allowed(&latest) && latest.expiry > now() {
                                return Ok(RedactedSecret(latest.access_token));
                            }
                            return Err("ChatGPT session changed; retry the request".into());
                        }
                        delete_credentials(s)?;
                    }
                    return Err("ChatGPT session expired; sign in again".into());
                }
            }
            return Err("ChatGPT token refresh failed".into());
        }
        let t: TokenResponse = response
            .json()
            .await
            .map_err(|_| "Invalid ChatGPT token response")?;
        c.access_token = t.access_token;
        if let Some(refresh) = t.refresh_token {
            c.refresh_token = Some(refresh);
        }
        if let Some(scope) = t.scope {
            c.scopes = scope.split_whitespace().map(str::to_owned).collect();
        }
        c.saved_at = now();
        c.expiry = c.saved_at.saturating_add(t.expires_in);
        save_credentials(s, &c)?;
    }
    if !plan_allowed(&c) {
        return Err("ChatGPT plan permission is required".into());
    }
    Ok(RedactedSecret(c.access_token))
}

#[cfg(test)]
#[path = "chatgpt_auth_tests.rs"]
mod tests;
