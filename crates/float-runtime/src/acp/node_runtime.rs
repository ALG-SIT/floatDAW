//! Private Node.js runtime for ACP adapters, used only when no system npm is found.
//!
//! The archive is the official nodejs.org build pinned by version and SHA-256, so a
//! user without Node.js can connect an agent without installing anything themselves.
use super::executable::Launcher;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const VERSION: &str = "24.22.2";
/// Upper bound on the downloaded archive; the official builds are about 40–60 MB.
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Dist {
    platform: &'static str,
    zip: bool,
    sha256: &'static str,
}

impl Dist {
    fn name(self) -> String {
        format!("node-v{VERSION}-{}", self.platform)
    }
    fn url(self) -> String {
        let ext = if self.zip { "zip" } else { "tar.gz" };
        format!("https://nodejs.org/dist/v{VERSION}/{}.{ext}", self.name())
    }
}

/// Hashes from <https://nodejs.org/dist/v24.22.2/SHASUMS256.txt>.
fn dist() -> Option<Dist> {
    let (platform, zip, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => (
            "darwin-arm64",
            false,
            "aa9549349e47dffaa42dcf95d6e06ade8c4bdafc980979883b88767670df385a",
        ),
        ("macos", "x86_64") => (
            "darwin-x64",
            false,
            "d5e336d588c45be0c37dbd52cc29895593009ca4997a77a1fd02815131ed0e52",
        ),
        ("linux", "aarch64") => (
            "linux-arm64",
            false,
            "95c264150aceb7f3437a29fd6984924f5f8d1511ea3cbd6c508b83f6c555dae2",
        ),
        ("linux", "x86_64") => (
            "linux-x64",
            false,
            "361718c444e49af2ca5a110c83ba6a8901143f23ab285ebbef0341f391f482a9",
        ),
        ("windows", "aarch64") => (
            "win-arm64",
            true,
            "f47968c213105077f64c6510f007632c0ca2574802a0b5067c327c49abe1c468",
        ),
        ("windows", "x86_64") => (
            "win-x64",
            true,
            "ca1bff5d8ead13c9f2ea404a176db46bd430704d5b5113734049fa365e7799e2",
        ),
        _ => return None,
    };
    Some(Dist {
        platform,
        zip,
        sha256,
    })
}

/// Node and npm's npx script inside an extracted official archive.
fn launcher_in(dir: &Path) -> Option<Launcher> {
    let (node, script) = if cfg!(windows) {
        (
            dir.join("node.exe"),
            dir.join("node_modules/npm/bin/npx-cli.js"),
        )
    } else {
        (
            dir.join("bin/node"),
            dir.join("lib/node_modules/npm/bin/npx-cli.js"),
        )
    };
    if !node.is_file() || !script.is_file() {
        return None;
    }
    // Launcher::at puts node's directory first on the child's PATH, so npm and the
    // adapters' `#!/usr/bin/env node` scripts resolve this runtime.
    let mut launcher = Launcher::at(node);
    launcher.arguments.push(script.into_os_string());
    Some(launcher)
}

/// Return the private runtime's npx launcher, downloading it on first use.
pub(super) async fn ensure() -> Result<Launcher, String> {
    // Serialize concurrent connects within this process; the final rename covers others.
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INSTALL.lock().await;
    let dist = dist().ok_or(
        "Node.js/npm was not found, and Float DAW cannot provide Node.js for this platform. Install Node.js and restart Float DAW.",
    )?;
    let root = crate::headless::config_dir().join("runtimes");
    ensure_in(&root, dist, &dist.url()).await
}

async fn ensure_in(root: &Path, dist: Dist, url: &str) -> Result<Launcher, String> {
    let target = root.join(dist.name());
    if let Some(launcher) = launcher_in(&target) {
        return Ok(launcher);
    }
    std::fs::create_dir_all(root).map_err(|_| "Cannot create the Node.js runtime directory")?;
    let archive = download(root, dist, url).await?;
    let root = root.to_path_buf();
    let name = dist.name();
    tokio::task::spawn_blocking(move || install(&root, &name, dist.zip, archive))
        .await
        .map_err(|_| "Node.js setup was interrupted".to_owned())??;
    launcher_in(&target).ok_or_else(|| "The downloaded Node.js runtime is incomplete".to_owned())
}

async fn download(root: &Path, dist: Dist, url: &str) -> Result<std::fs::File, String> {
    use std::io::{Seek, Write};
    let failed = |_| "Cannot download Node.js. Check the network connection and try again.";
    let mut response = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(15 * 60))
        .build()
        .map_err(failed)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;
    let mut file = tempfile::tempfile_in(root).map_err(|_| "Cannot store the Node.js download")?;
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        size += chunk.len() as u64;
        if size > MAX_ARCHIVE_BYTES {
            return Err("The Node.js download is unexpectedly large".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|_| "Cannot store the Node.js download")?;
    }
    let digest = hasher.finalize();
    let hex = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if hex != dist.sha256 {
        return Err("The Node.js download failed its integrity check".into());
    }
    file.rewind()
        .map_err(|_| "Cannot read the Node.js download")?;
    Ok(file)
}

fn install(root: &Path, name: &str, zip: bool, archive: std::fs::File) -> Result<(), String> {
    let staging = tempfile::tempdir_in(root).map_err(|_| "Cannot prepare the Node.js runtime")?;
    const EXTRACT_FAILED: &str = "Cannot extract the Node.js runtime";
    if zip {
        zip::ZipArchive::new(archive)
            .and_then(|mut archive| archive.extract(staging.path()))
            .map_err(|_| EXTRACT_FAILED)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(archive))
            .unpack(staging.path())
            .map_err(|_| EXTRACT_FAILED)?;
    }
    let unpacked = staging.path().join(name);
    if launcher_in(&unpacked).is_none() {
        return Err("The downloaded Node.js runtime is incomplete".into());
    }
    let target: PathBuf = root.join(name);
    match std::fs::rename(&unpacked, &target) {
        Ok(()) => Ok(()),
        // Another Float DAW process finished the same install first.
        Err(_) if launcher_in(&target).is_some() => Ok(()),
        Err(_) => Err("Cannot install the Node.js runtime".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_platform_pins_an_official_archive() {
        if let Some(dist) = dist() {
            assert_eq!(dist.sha256.len(), 64);
            assert!(
                dist.url()
                    .starts_with("https://nodejs.org/dist/v24.22.2/node-v24.22.2-")
            );
            assert_eq!(dist.zip, cfg!(windows));
        }
    }

    #[test]
    fn an_existing_runtime_is_reused_and_runs_npx_through_its_own_node() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("node");
        let (node, script) = if cfg!(windows) {
            (
                dir.join("node.exe"),
                dir.join("node_modules/npm/bin/npx-cli.js"),
            )
        } else {
            (
                dir.join("bin/node"),
                dir.join("lib/node_modules/npm/bin/npx-cli.js"),
            )
        };
        assert!(launcher_in(&dir).is_none());
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, []).unwrap();
        assert!(
            launcher_in(&dir).is_none(),
            "npm is required as well as node"
        );
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, []).unwrap();
        let launcher = launcher_in(&dir).unwrap();
        assert_eq!(launcher.executable, node);
        assert_eq!(launcher.arguments, vec![script.into_os_string()]);
        assert_eq!(
            std::env::split_paths(&launcher.path).next().as_deref(),
            node.parent()
        );
    }

    #[tokio::test]
    async fn a_download_with_the_wrong_hash_is_rejected_and_not_installed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await;
            let body = b"not node";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        });
        let root = tempfile::tempdir().unwrap();
        let dist = Dist {
            platform: "test",
            zip: false,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        };
        let error = ensure_in(root.path(), dist, &format!("http://{address}/node.tar.gz"))
            .await
            .err()
            .unwrap();
        assert!(error.contains("integrity"), "{error}");
        assert!(!root.path().join(dist.name()).exists());
    }

    /// Downloads the real archive and runs `npx --version` with it.
    #[tokio::test]
    #[ignore = "downloads Node.js from nodejs.org"]
    async fn the_official_runtime_downloads_and_runs_npx() {
        let root = tempfile::tempdir().unwrap();
        let dist = dist().unwrap();
        let launcher = ensure_in(root.path(), dist, &dist.url()).await.unwrap();
        let output = tokio::process::Command::new(&launcher.executable)
            .env("PATH", &launcher.path)
            .args(&launcher.arguments)
            .arg("--version")
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .starts_with(char::is_numeric)
        );
        // A second call reuses the installed runtime without downloading again.
        let again = ensure_in(root.path(), dist, "http://127.0.0.1:9/unreachable")
            .await
            .unwrap();
        assert_eq!(again.executable, launcher.executable);
    }
}
