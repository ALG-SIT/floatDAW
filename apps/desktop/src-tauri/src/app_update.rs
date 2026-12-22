//! Desktop-only, manual updater. Network metadata is never an installation authority.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use reqwest::Url;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tauri::{Manager, Runtime};

/// Release feed of this product. Derived products must point to their own releases.
const ENDPOINT: &str = "https://github.com/ALG-SIT/floatDAW/releases/latest/download/latest.json";
/// Public half of the release signing key (`tauri signer generate`).
#[cfg_attr(float_update_test_feed, allow(dead_code))]
const PUBLIC_KEY: &str = include_str!("../updater.pub");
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
    ProjectBusy,
    OtherInstances,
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

/// The published asset for one install target. The name is part of the signed trusted
/// comment, so it binds the signed bytes to a version and a platform.
fn asset_name(target: &str, version: &Version) -> Option<String> {
    Some(match target {
        "darwin-aarch64" => format!("Float.DAW_{version}_aarch64.app.tar.gz"),
        "windows-x86_64" => format!("Float.DAW_{version}_x64-setup.exe"),
        "linux-x86_64-deb" => format!("Float.DAW_{version}_amd64.deb"),
        "linux-x86_64-portable" => format!("float-daw-{version}-linux-amd64.tar.gz"),
        _ => return None,
    })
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
        if tauri::is_dev() || cfg!(feature = "e2e") {
            return Err(UpdateError::Unsupported);
        }
        // Only `bun run bundle` sets this. A plain Cargo build is not an installation.
        if !cfg!(float_release_bundle) {
            return Err(UpdateError::NotConfigured);
        }
        #[cfg(float_update_test_feed)]
        return test_feed::source().ok_or(UpdateError::NotConfigured);
        #[cfg(not(float_update_test_feed))]
        Self::parse(ENDPOINT, PUBLIC_KEY).ok_or(UpdateError::NotConfigured)
    }

    fn release_asset(&self, url: &Url, version: &Version, name: &str) -> bool {
        url.origin() == self.endpoint.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == format!("{}v{version}/{name}", self.asset_prefix)
    }

    /// Verifies the bytes and that they were signed under exactly this asset name.
    fn verify(&self, bytes: &[u8], signature: &str, name: &str) -> Result<(), UpdateError> {
        let signature = decode_envelope(signature)
            .and_then(|text| Signature::decode(&text).ok())
            .ok_or(UpdateError::SignatureFailed)?;
        self.key
            .verify(bytes, &signature, false)
            .map_err(|_| UpdateError::SignatureFailed)?;
        // `verify` also covers the trusted comment. Without this comparison, unsigned
        // release metadata could offer an older signed package as a new version.
        if signature
            .trusted_comment()
            .split('\t')
            .filter_map(|field| field.strip_prefix("file:"))
            .eq([name])
        {
            Ok(())
        } else {
            Err(UpdateError::SignatureFailed)
        }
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
    asset_name: String,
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
    let asset_name = asset_name(target, &version).ok_or(UpdateError::CheckFailed)?;
    if !source.release_asset(&asset.url, &version, &asset_name) || asset.signature.trim().is_empty()
    {
        return Err(UpdateError::CheckFailed);
    }
    Ok(Some(Offer {
        version,
        notes: manifest
            .notes
            .map(|notes| notes.chars().take(4000).collect()),
        asset: asset.clone(),
        asset_name,
        package: None,
    }))
}

fn allowed_transport(url: &Url, host: &str) -> bool {
    #[cfg(float_update_test_feed)]
    if test_feed::is_loopback(url) {
        return true;
    }
    is_https_host(url, host)
}

async fn fetch(url: Url, limit: usize, timeout: Duration) -> Result<Vec<u8>, ()> {
    let client = reqwest::Client::builder()
        .https_only(!cfg!(float_update_test_feed))
        .timeout(timeout)
        .read_timeout(Duration::from_secs(30))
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
            .any(|host| allowed_transport(attempt.url(), host))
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

fn source<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<(Source, platform::Target), UpdateError> {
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
    // Cargo binaries, mounted disk images and unknown layouts are not install targets.
    tauri::process::current_binary(&app.env()).map_err(|_| UpdateError::Unsupported)?;
    Ok((source, platform::install_target()?))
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
    let (source, target) = source(&app)?;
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
    *offer = select_offer(manifest, current, &source, target.key())?;
    Ok(view(current, None, offer.as_ref()))
}

pub(crate) async fn download<R: Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateStatus, UpdateError> {
    let (source, _) = source(&app)?;
    let state = app.state::<AppUpdater>();
    let mut offer = state.0.try_lock().map_err(|_| UpdateError::Busy)?;
    let candidate = offer.as_mut().ok_or(UpdateError::NotReady)?;
    if candidate.package.is_none() {
        let bytes = fetch(
            candidate.asset.url.clone(),
            PACKAGE_LIMIT,
            Duration::from_secs(30 * 60),
        )
        .await
        .map_err(|_| UpdateError::DownloadFailed)?;
        source.verify(&bytes, &candidate.asset.signature, &candidate.asset_name)?;
        candidate.package = Some(VerifiedPackage(bytes));
    }
    Ok(view(&app.package_info().version, None, offer.as_ref()))
}

pub(crate) async fn apply<R: Runtime>(
    app: tauri::AppHandle<R>,
    version: String,
) -> Result<(), UpdateError> {
    let (_, target) = source(&app)?;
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
        platform::apply(&worker, &target, package, &version)
    })
    .await
    .map_err(|_| UpdateError::InstallFailed)?
}

fn install_alone(install: impl FnOnce() -> Result<(), UpdateError>) -> Result<(), UpdateError> {
    let _only = float_runtime::instances::only_instance().ok_or(UpdateError::OtherInstances)?;
    install()
}

/// Saves and freezes the open project, runs `install`, then requests `finish`.
///
/// Everything that can be rejected without touching the installation belongs before this
/// call. When `install` fails, dropping the lease reopens the project for editing.
fn install_and_exit<R: Runtime>(
    app: &tauri::AppHandle<R>,
    install: impl FnOnce() -> Result<(), UpdateError>,
    finish: impl FnOnce(&tauri::AppHandle<R>),
) -> Result<(), UpdateError> {
    if let Some(runtime) = app.try_state::<Arc<crate::DesktopRuntime>>() {
        let lease = crate::acquire_project_transition(app, &runtime)
            .map_err(|_| UpdateError::ProjectBusy)?;
        crate::validate_handoff_quiescent(&runtime).map_err(|_| UpdateError::ProjectBusy)?;
        runtime
            .facade()
            .save_complete_project()
            .map_err(|_| UpdateError::SaveFailed)?;
        if runtime
            .facade()
            .has_unsaved_changes()
            .map_err(|_| UpdateError::SaveFailed)?
        {
            return Err(UpdateError::SaveFailed);
        }
        lease.seal().map_err(|_| UpdateError::ProjectBusy)?;
        install_alone(install)?;
        lease.keep_frozen_for_exit();
    } else {
        // The settings panel is also available before any project is open.
        // Serialize the swap with choose/prepare_project's transition to Loading.
        let document = app.state::<Arc<crate::LaunchDocument>>();
        document
            .ensure_hub_committed()
            .map_err(|_| UpdateError::ProjectBusy)?;
        let mut startup = document
            .state
            .lock()
            .map_err(|_| UpdateError::ProjectBusy)?;
        if !matches!(
            startup.phase,
            crate::StartupPhase::Hub | crate::StartupPhase::Error
        ) {
            return Err(UpdateError::ProjectBusy);
        }
        install_alone(install)?;
        // Keep project selection closed until the process exits.
        startup.phase = crate::StartupPhase::Loading;
    }
    app.state::<Arc<crate::CloseInProgress>>()
        .approved
        .store(true, std::sync::atomic::Ordering::Release);
    finish(app);
    Ok(())
}

#[cfg(unix)]
mod archive;

#[cfg(target_os = "linux")]
#[path = "app_update/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "app_update/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "app_update/windows.rs"]
mod platform;

#[cfg(float_update_test_feed)]
pub(crate) mod test_feed;

#[cfg(test)]
mod tests;
