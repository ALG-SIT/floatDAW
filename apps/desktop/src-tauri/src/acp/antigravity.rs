//! Google's Antigravity ACP server, downloaded by Float DAW itself (ADR-0135).
//!
//! The npm launcher used before fetched a ~470 MB archive inside the first
//! `initialize` request, so slow connections hit the 90-second handshake limit and
//! the half-finished install then printed progress on the JSON-RPC stdout. Float now
//! downloads the official archive before starting the server, verifies it against a
//! pinned SHA-256, and only exposes a complete directory to the launcher.
//!
//! Invariant: an install never deletes or overwrites an existing directory. Each pinned
//! release gets its own directory, published once by renaming a finished staging copy,
//! so a running older server and files the user placed by hand are never touched.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// The agy_acp_server release pinned by Float DAW.
pub(super) const AGY_VERSION: &str = "1.1.1";
/// Written last, so its presence means the extracted directory is complete.
const STAMP: &str = ".float-installed.json";

#[derive(Clone, Copy, Debug)]
pub(super) struct Release {
    platform: &'static str,
    url: &'static str,
    sha256: &'static str,
    bytes: u64,
    command: &'static str,
}

/// URLs and digests match the ACP registry entry for antigravity-acp
/// (<https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json>). The
/// registry publishes no digest, so these were measured against the archives on
/// dl.google.com (the same values the `@bamoo456/antigravity-acp@0.1.1` launcher pins).
pub(super) fn release() -> Option<Release> {
    release_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn release_for(os: &str, arch: &str) -> Option<Release> {
    Some(match (os, arch) {
        ("macos", "aarch64") => Release {
            platform: "darwin-arm64",
            url: "https://dl.google.com/agy-extensions/releases/macos/agy-acp-server-agy_acp_server_1.1.1-darwin-arm64.zip",
            sha256: "fdfa915652cdb7ba8085cc8fffed072cbe009251aa2c951aabdda07a8c28a189",
            bytes: 316_014_828,
            command: "agy_acp_server.par",
        },
        ("linux", "x86_64") => Release {
            platform: "linux-x64",
            url: "https://dl.google.com/agy-extensions/releases/linux/agy-acp-server-agy_acp_server_1.1.1-linux-x86_64.zip",
            sha256: "38f62d01b32deb0907b3d39a71ec301fd36369f6ffd1cf262d4af385177f79df",
            bytes: 681_969_407,
            command: "agy_acp_server.par",
        },
        ("linux", "aarch64") => Release {
            platform: "linux-arm64",
            url: "https://dl.google.com/agy-extensions/releases/linux/agy-acp-server-agy_acp_server_1.1.1-linux-arm64.zip",
            sha256: "ed69e64b308fcb123ab54bf3277bf9cb0d651064f885ea5aab0ff520c7175398",
            bytes: 656_572_786,
            command: "agy_acp_server.par",
        },
        ("windows", "x86_64") => Release {
            platform: "win32-x64",
            url: "https://dl.google.com/agy-extensions/releases/windows/agy-acp-server-agy_acp_server_1.1.1-windows-x86_64.zip",
            sha256: "47cb50eef14f0a4655d78cfcfda869bcea7aaee5f9787e936bc2935ea612c3b8",
            bytes: 468_238_392,
            command: "agy_acp_server.exe",
        },
        ("windows", "aarch64") => Release {
            platform: "win32-arm64",
            url: "https://dl.google.com/agy-extensions/releases/windows/agy-acp-server-agy_acp_server_1.1.1-windows-arm64.zip",
            sha256: "35f4b1f47ba6a3fea7b0a3e30010df5ea73a64b4f0e7cf991cddc673ddfbcafc",
            bytes: 468_521_191,
            command: "agy_acp_server.exe",
        },
        _ => return None,
    })
}

/// Download progress shown while the Connect request is still running.
static PHASE: AtomicU8 = AtomicU8::new(PHASE_IDLE);
static DOWNLOADED: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
const PHASE_IDLE: u8 = 0;
const PHASE_DOWNLOADING: u8 = 1;
const PHASE_EXTRACTING: u8 = 2;

/// `{phase, downloaded, total}` for the panel; phase is idle, downloading or extracting.
pub(super) fn status() -> serde_json::Value {
    let phase = match PHASE.load(Ordering::Relaxed) {
        PHASE_DOWNLOADING => "downloading",
        PHASE_EXTRACTING => "extracting",
        _ => "idle",
    };
    serde_json::json!({
        "phase": phase,
        "downloaded": DOWNLOADED.load(Ordering::Relaxed),
        "total": TOTAL.load(Ordering::Relaxed),
    })
}

struct PhaseReset;
impl Drop for PhaseReset {
    fn drop(&mut self) {
        PHASE.store(PHASE_IDLE, Ordering::Relaxed);
    }
}

/// Float-managed copies live apart from `acp-adapters/antigravity`, which belongs to the
/// user. Each release has its own directory, so a version bump never replaces files a
/// running server holds open.
fn install_dir(release: Release) -> PathBuf {
    crate::headless::config_dir()
        .join("acp-adapters")
        .join("antigravity-managed")
        .join(format!("{AGY_VERSION}-{}", release.platform))
}

/// Return the server executable, downloading the pinned release on first use.
pub(super) async fn ensure() -> Result<PathBuf, String> {
    // Serialize concurrent connects within this process; the final rename covers others.
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INSTALL.lock().await;
    let release = release().ok_or(
        "Google does not publish the Antigravity ACP server for this platform (supported: macOS Apple silicon, Windows, Linux).",
    )?;
    ensure_in(&install_dir(release), release, release.url).await
}

pub(super) fn managed_installed() -> bool {
    release().is_some_and(|r| installed(&install_dir(r), r).is_some())
}

fn installed(dir: &Path, release: Release) -> Option<PathBuf> {
    let stamp: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(STAMP)).ok()?).ok()?;
    let command = dir.join(release.command);
    (stamp["agyVersion"] == AGY_VERSION
        && stamp["platform"] == release.platform
        && command.is_file())
    .then_some(command)
}

async fn ensure_in(target: &Path, release: Release, url: &str) -> Result<PathBuf, String> {
    if let Some(command) = installed(target, release) {
        return Ok(command);
    }
    let root = target
        .parent()
        .ok_or("Invalid Antigravity install directory")?;
    std::fs::create_dir_all(root).map_err(|_| "Cannot create the Antigravity install directory")?;
    let _reset = PhaseReset;
    let archive = download(root, release, url).await?;
    PHASE.store(PHASE_EXTRACTING, Ordering::Relaxed);
    let root = root.to_path_buf();
    let target_owned = target.to_path_buf();
    tokio::task::spawn_blocking(move || install(&root, &target_owned, release, archive))
        .await
        .map_err(|_| "Antigravity setup was interrupted".to_owned())??;
    installed(target, release)
        .ok_or_else(|| "The downloaded Antigravity server is incomplete".to_owned())
}

async fn download(root: &Path, release: Release, url: &str) -> Result<std::fs::File, String> {
    use std::io::{Seek, Write};
    let failed =
        |_| "Cannot download the Antigravity server. Check the network connection and try again.";
    // No total timeout: ~470 MB may take many minutes. A stalled read still fails.
    let mut response = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(failed)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let mut file =
        tempfile::tempfile_in(root).map_err(|_| "Cannot store the Antigravity download")?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    DOWNLOADED.store(0, Ordering::Relaxed);
    TOTAL.store(release.bytes, Ordering::Relaxed);
    PHASE.store(PHASE_DOWNLOADING, Ordering::Relaxed);
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        size += chunk.len() as u64;
        if size > release.bytes {
            return Err("The Antigravity download is unexpectedly large".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(
            |_| "Cannot store the Antigravity download. Check that the disk has about 1.5 GB free.",
        )?;
        DOWNLOADED.store(size, Ordering::Relaxed);
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if size != release.bytes || hex != release.sha256 {
        return Err("The Antigravity download failed its integrity check".into());
    }
    file.rewind()
        .map_err(|_| "Cannot read the Antigravity download")?;
    Ok(file)
}

fn install(
    root: &Path,
    target: &Path,
    release: Release,
    archive: std::fs::File,
) -> Result<(), String> {
    let staging =
        tempfile::tempdir_in(root).map_err(|_| "Cannot prepare the Antigravity server")?;
    zip::ZipArchive::new(archive)
        .and_then(|mut archive| archive.extract(staging.path()))
        .map_err(
            |_| "Cannot extract the Antigravity server. Check that the disk has about 1.5 GB free.",
        )?;
    if !staging.path().join(release.command).is_file() {
        return Err("The downloaded Antigravity server is incomplete".into());
    }
    std::fs::write(
        staging.path().join(STAMP),
        serde_json::to_vec(&serde_json::json!({
            "agyVersion": AGY_VERSION,
            "platform": release.platform,
            "sha256": release.sha256,
        }))
        .map_err(|_| "Cannot record the Antigravity install")?,
    )
    .map_err(|_| "Cannot record the Antigravity install")?;
    // Publish by rename only. If the target already exists (another process finished
    // first, or an unexpected directory is in the way), it is left untouched and the
    // staging copy is dropped with the TempDir.
    // macOS/Linux rename replaces an empty directory, so check first; the remaining race
    // with another Float install is covered by the `installed` check below.
    if target.exists() {
        return installed(target, release)
            .map(|_| ())
            .ok_or_else(|| "Cannot install the Antigravity server".to_owned());
    }
    match std::fs::rename(staging.path(), target) {
        Ok(()) => {
            let _ = staging.keep();
            Ok(())
        }
        Err(_) if installed(target, release).is_some() => Ok(()),
        Err(_) => Err("Cannot install the Antigravity server".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn every_published_platform_pins_an_official_archive() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
            ("windows", "aarch64"),
        ] {
            let release = release_for(os, arch).unwrap();
            assert_eq!(release.sha256.len(), 64);
            assert!(
                release
                    .url
                    .starts_with("https://dl.google.com/agy-extensions/releases/")
            );
            assert!(
                release
                    .url
                    .contains(&format!("agy_acp_server_{AGY_VERSION}-"))
            );
            assert_eq!(release.command.ends_with(".exe"), os == "windows");
        }
        // Google publishes no Intel macOS build.
        assert!(release_for("macos", "x86_64").is_none());
    }

    fn fixture_zip(command: &str) -> (Vec<u8>, String) {
        let mut bytes = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
            let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            zip.start_file(command, options).unwrap();
            zip.write_all(b"server").unwrap();
            zip.start_file("localharness_external", options).unwrap();
            zip.write_all(b"helper").unwrap();
            zip.finish().unwrap();
        }
        let hex = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        (bytes, hex)
    }

    async fn serve_once(body: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        });
        format!("http://{address}/agy.zip")
    }

    fn leak(value: String) -> &'static str {
        Box::leak(value.into_boxed_str())
    }

    #[tokio::test]
    async fn a_verified_archive_installs_atomically_and_is_reused() {
        let (bytes, sha256) = fixture_zip("agy_acp_server.exe");
        let release = Release {
            platform: "test",
            url: "",
            sha256: leak(sha256),
            bytes: bytes.len() as u64,
            command: "agy_acp_server.exe",
        };
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("1.1.1-test");
        let url = serve_once(bytes).await;
        let command = ensure_in(&target, release, &url).await.unwrap();
        assert_eq!(command, target.join("agy_acp_server.exe"));
        assert_eq!(std::fs::read(&command).unwrap(), b"server");
        assert!(target.join("localharness_external").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&command).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "the server must stay executable");
        }
        // The next connect reuses it without touching the network.
        let again = ensure_in(&target, release, "http://127.0.0.1:9/unreachable")
            .await
            .unwrap();
        assert_eq!(again, command);
        // Only the install itself remains beside it (no staging or download files).
        let leftovers = std::fs::read_dir(root.path()).unwrap().count();
        assert_eq!(leftovers, 1);
        assert_eq!(status()["phase"], "idle");
    }

    #[tokio::test]
    async fn an_unexpected_existing_directory_is_never_deleted_or_overwritten() {
        let (bytes, sha256) = fixture_zip("agy_acp_server.exe");
        let release = Release {
            platform: "test",
            url: "",
            sha256: leak(sha256),
            bytes: bytes.len() as u64,
            command: "agy_acp_server.exe",
        };
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("1.1.1-test");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("user-file"), b"keep").unwrap();
        let url = serve_once(bytes).await;
        assert!(ensure_in(&target, release, &url).await.is_err());
        assert_eq!(std::fs::read(target.join("user-file")).unwrap(), b"keep");
        assert!(!target.join("agy_acp_server.exe").exists());
        // The staging copy is cleaned up; only the untouched directory remains.
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);

        // An empty directory is not replaced either.
        std::fs::remove_dir_all(&target).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        let (bytes, _) = fixture_zip("agy_acp_server.exe");
        let url = serve_once(bytes).await;
        assert!(ensure_in(&target, release, &url).await.is_err());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    }

    #[test]
    fn each_release_has_its_own_managed_directory() {
        let release = release_for("windows", "x86_64").unwrap();
        let dir = install_dir(release);
        assert!(dir.ends_with("acp-adapters/antigravity-managed/1.1.1-win32-x64"));
    }

    #[tokio::test]
    async fn a_download_with_the_wrong_hash_is_rejected_and_not_installed() {
        let (bytes, _) = fixture_zip("agy_acp_server.par");
        let release = Release {
            platform: "test",
            url: "",
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            bytes: bytes.len() as u64,
            command: "agy_acp_server.par",
        };
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("1.1.1-test");
        let url = serve_once(bytes).await;
        let error = ensure_in(&target, release, &url).await.unwrap_err();
        assert!(error.contains("integrity"), "{error}");
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Downloads the real archive (~300–700 MB) and checks the pinned digest.
    #[tokio::test]
    #[ignore = "downloads the Antigravity server from dl.google.com"]
    async fn the_official_archive_downloads_and_installs() {
        let root = tempfile::tempdir().unwrap();
        let release = release().unwrap();
        let target = root.path().join("antigravity");
        let command = ensure_in(&target, release, release.url).await.unwrap();
        assert!(command.is_file());
    }
}
