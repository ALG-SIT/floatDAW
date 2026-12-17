//! Desktop-only, manual updater. Network metadata is never an installation authority.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use reqwest::Url;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Duration};
use tauri::{Manager, Runtime};

const METADATA_LIMIT: usize = 256 * 1024;
const PACKAGE_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UpdateError {
    NotConfigured,
    Unsupported,
    DesktopOnly,
    Busy,
    CheckFailed,
    DownloadFailed,
    SignatureFailed,
    NotReady,
    #[cfg(target_os = "macos")]
    ProjectBusy,
    #[cfg(target_os = "macos")]
    SaveFailed,
    InstallFailed,
}

#[derive(Serialize)]
pub(crate) struct UpdateStatus {
    current_version: String,
    unavailable: Option<UpdateError>,
    offer: Option<OfferView>,
}

#[derive(Serialize)]
struct OfferView {
    version: String,
    notes: Option<String>,
    verified: bool,
}

struct Source {
    endpoint: Url,
    key: PublicKey,
    asset_prefix: String,
}

fn is_https_host(url: &Url, host: &str) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn decode_envelope(value: &str) -> Option<String> {
    String::from_utf8(STANDARD.decode(value.trim()).ok()?).ok()
}

impl Source {
    fn parse(endpoint: &str, key: &str) -> Option<Self> {
        let endpoint = Url::parse(endpoint.trim()).ok()?;
        if !is_https_host(&endpoint, "github.com") || endpoint.query().is_some() {
            return None;
        }
        let mut path = endpoint.path_segments()?;
        let (owner, repo) = (path.next()?, path.next()?);
        let component = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        };
        if !component(owner)
            || !component(repo)
            || !path.eq(["releases", "latest", "download", "latest.json"])
        {
            return None;
        }
        let asset_prefix = format!("/{owner}/{repo}/releases/download/");
        let key = PublicKey::decode(&decode_envelope(key)?).ok()?;
        Some(Self {
            endpoint,
            key,
            asset_prefix,
        })
    }

    fn configured() -> Result<Self, UpdateError> {
        if !cfg!(target_os = "macos") || tauri::is_dev() || cfg!(feature = "e2e") {
            return Err(UpdateError::Unsupported);
        }
        if !cfg!(float_update_signed_bundle) {
            return Err(UpdateError::NotConfigured);
        }
        Self::parse(
            option_env!("FLOAT_UPDATE_ENDPOINT").unwrap_or_default(),
            option_env!("FLOAT_UPDATE_PUBLIC_KEY").unwrap_or_default(),
        )
        .ok_or(UpdateError::NotConfigured)
    }

    fn release_asset(&self, url: &Url, version: &Version, extension: &str) -> bool {
        is_https_host(url, "github.com")
            && url.query().is_none()
            && url
                .path()
                .strip_prefix(&self.asset_prefix)
                .is_some_and(|asset| {
                    asset.split_once('/').is_some_and(|(tag, name)| {
                        tag == format!("v{version}")
                            && !name.contains('/')
                            && name.ends_with(extension)
                    })
                })
    }

    fn verify(&self, bytes: &[u8], signature: &str) -> Result<(), UpdateError> {
        let signature = decode_envelope(signature)
            .and_then(|text| Signature::decode(&text).ok())
            .ok_or(UpdateError::SignatureFailed)?;
        self.key
            .verify(bytes, &signature, false)
            .map_err(|_| UpdateError::SignatureFailed)
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    notes: Option<String>,
    platforms: HashMap<String, Asset>,
}

#[derive(Clone, Deserialize)]
struct Asset {
    url: Url,
    signature: String,
}

struct Offer {
    version: Version,
    notes: Option<String>,
    asset: Asset,
    package: Option<VerifiedPackage>,
}

// Only download can construct this in production, after checking the Tauri signature.
struct VerifiedPackage(Vec<u8>);

fn select_offer(
    manifest: Manifest,
    current: &Version,
    source: &Source,
    target: &str,
) -> Result<Option<Offer>, UpdateError> {
    let version = Version::parse(
        manifest
            .version
            .strip_prefix('v')
            .unwrap_or(&manifest.version),
    )
    .map_err(|_| UpdateError::CheckFailed)?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(UpdateError::CheckFailed);
    }
    if version.cmp_precedence(current).is_le() {
        return Ok(None);
    }
    let asset = manifest
        .platforms
        .get(target)
        .ok_or(UpdateError::CheckFailed)?;
    if !source.release_asset(&asset.url, &version, ".app.tar.gz")
        || asset.signature.trim().is_empty()
    {
        return Err(UpdateError::CheckFailed);
    }
    Ok(Some(Offer {
        version,
        notes: manifest
            .notes
            .map(|notes| notes.chars().take(4000).collect()),
        asset: asset.clone(),
        package: None,
    }))
}

async fn fetch(url: Url, limit: usize, timeout: Duration) -> Result<Vec<u8>, ()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many update redirects");
            }
            if [
                "github.com",
                "release-assets.githubusercontent.com",
                "objects.githubusercontent.com",
            ]
            .iter()
            .any(|host| is_https_host(attempt.url(), host))
            {
                attempt.follow()
            } else {
                attempt.error("invalid update redirect")
            }
        }))
        .build()
        .map_err(|_| ())?;
    let mut response = client.get(url).send().await.map_err(|_| ())?;
    if !response.status().is_success()
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if chunk.len() > limit - bytes.len() {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Default)]
pub(crate) struct AppUpdater(tokio::sync::Mutex<Option<Offer>>);

pub(crate) fn headless_status() -> UpdateStatus {
    UpdateStatus {
        current_version: env!("CARGO_PKG_VERSION").to_owned(),
        unavailable: Some(UpdateError::DesktopOnly),
        offer: None,
    }
}

fn view(
    version: &Version,
    unavailable: Option<UpdateError>,
    offer: Option<&Offer>,
) -> UpdateStatus {
    UpdateStatus {
        current_version: version.to_string(),
        unavailable,
        offer: offer.map(|offer| OfferView {
            version: offer.version.to_string(),
            notes: offer.notes.clone(),
            verified: offer.package.is_some(),
        }),
    }
}

fn source<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<Source, UpdateError> {
    let source = Source::configured()?;
    if !app
        .state::<std::sync::Arc<crate::LaunchDocument>>()
        .dialogs_allowed_for_update()
    {
        return Err(UpdateError::DesktopOnly);
    }
    // Tauri replays launch arguments on restart. Never replay a create request.
    if app.env().args_os.iter().any(|arg| arg == "--new-project") {
        return Err(UpdateError::Unsupported);
    }
    // A Cargo binary and a mounted/translocated installer are not install targets.
    tauri::process::current_binary(&app.env()).map_err(|_| UpdateError::Unsupported)?;
    install_target()?;
    Ok(source)
}

pub(crate) async fn status<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateStatus, UpdateError> {
    let current = &app.package_info().version;
    let unavailable = source(&app).err();
    let offer = app.state::<AppUpdater>();
    let offer = offer.0.try_lock().map_err(|_| UpdateError::Busy)?;
    Ok(view(current, unavailable, offer.as_ref()))
}

pub(crate) async fn check<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateStatus, UpdateError> {
    let source = source(&app)?;
    let state = app.state::<AppUpdater>();
    let mut offer = state.0.try_lock().map_err(|_| UpdateError::Busy)?;
    *offer = None;
    let bytes = fetch(
        source.endpoint.clone(),
        METADATA_LIMIT,
        Duration::from_secs(15),
    )
    .await
    .map_err(|_| UpdateError::CheckFailed)?;
    let manifest = serde_json::from_slice(&bytes).map_err(|_| UpdateError::CheckFailed)?;
    let current = &app.package_info().version;
    *offer = select_offer(
        manifest,
        current,
        &source,
        &format!("darwin-{}", std::env::consts::ARCH),
    )?;
    Ok(view(current, None, offer.as_ref()))
}

pub(crate) async fn download<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateStatus, UpdateError> {
    let source = source(&app)?;
    let state = app.state::<AppUpdater>();
    let mut offer = state.0.try_lock().map_err(|_| UpdateError::Busy)?;
    let candidate = offer.as_mut().ok_or(UpdateError::NotReady)?;
    if candidate.package.is_none() {
        let bytes = fetch(
            candidate.asset.url.clone(),
            PACKAGE_LIMIT,
            Duration::from_secs(300),
        )
        .await
        .map_err(|_| UpdateError::DownloadFailed)?;
        source.verify(&bytes, &candidate.asset.signature)?;
        candidate.package = Some(VerifiedPackage(bytes));
    }
    Ok(view(&app.package_info().version, None, offer.as_ref()))
}

pub(crate) async fn apply<R: Runtime>(
    app: tauri::AppHandle<R>,
    version: String,
) -> Result<(), UpdateError> {
    source(&app)?;
    let target = install_target()?;
    let state = app.state::<AppUpdater>();
    let mut offer = state.0.try_lock().map_err(|_| UpdateError::Busy)?;
    let candidate = offer.as_mut().ok_or(UpdateError::NotReady)?;
    if version != candidate.version.to_string() {
        return Err(UpdateError::NotReady);
    }
    let guard = app
        .state::<std::sync::Arc<crate::CloseInProgress>>()
        .inner()
        .try_begin()
        .ok_or(UpdateError::Busy)?;
    // Consume the approval in the native process. No user-supplied bytes, paths or URLs
    // reach installation, and retrying a failed apply requires downloading again.
    let package = candidate.package.take().ok_or(UpdateError::NotReady)?;
    let worker = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _close_guard = guard;
        apply_worker(worker, &target, package, &version)
    })
    .await
    .map_err(|_| UpdateError::InstallFailed)?
}

#[cfg(not(target_os = "macos"))]
fn install_target() -> Result<std::path::PathBuf, UpdateError> {
    Err(UpdateError::Unsupported)
}

#[cfg(not(target_os = "macos"))]
fn apply_worker<R: Runtime>(
    _app: tauri::AppHandle<R>,
    _target: &std::path::Path,
    package: VerifiedPackage,
    _version: &str,
) -> Result<(), UpdateError> {
    drop(package.0);
    Err(UpdateError::Unsupported)
}

#[cfg(target_os = "macos")]
use macos::{apply_worker, install_target};
#[cfg(target_os = "macos")]
mod macos;

#[cfg(test)]
mod tests;
