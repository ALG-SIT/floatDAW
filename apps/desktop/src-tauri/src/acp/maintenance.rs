//! Explicit, versioned installs. No writes to PATH, npm config, or existing installations.
use super::{Agent, Connection, antigravity, executable::Launcher, node_runtime, process};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const REGISTRY: &str = "https://registry.npmjs.org";
const MAX_ARCHIVE_BYTES: u64 = 384 * 1024 * 1024;
const STAMP: &str = ".float-installed-version";

#[derive(Clone, Copy)]
struct Release {
    package: &'static str,
    version: &'static str,
    digest: &'static str,
    entry: &'static str,
    node: bool,
    google: Option<GoogleAsset>,
}

#[derive(Clone, Copy)]
struct GoogleAsset {
    path: &'static str,
    raw_executable: bool,
}

fn antigravity_update(os: &str, arch: &str) -> Option<Release> {
    // ACP registry pins the CLI entry, arguments and digest for each platform.
    let (path, digest) = match (os, arch) {
        ("macos", "aarch64") => (
            "darwin-arm/cli_mac_arm64.tar.gz",
            "635d63a0ef40890a9f5ed2079278925e3de568ae543e777309ead23b33699c82",
        ),
        ("macos", "x86_64") => (
            "darwin-x64/cli_mac_x64.tar.gz",
            "788ffe1d0044d2b927a3764d51abbc60d2a03cb45882489d4f149dfd473db992",
        ),
        ("linux", "x86_64") => (
            "linux-x64/cli_linux_x64.tar.gz",
            "e27ebe5049e0dd31d5d7340ac02375e15cacc892e879050343ad2446ffb35a5b",
        ),
        ("linux", "aarch64") => (
            "linux-arm/cli_linux_arm64.tar.gz",
            "81645d3773b58e47a172b714110cc86ac98ff3533d60bd6169b736234817fa32",
        ),
        ("windows", "x86_64") => (
            "windows-x64/cli_windows_x64.exe",
            "bf14c83056131bbb96e0c33ce2596483664cfe94cd3702744f1644f41280902a",
        ),
        ("windows", "aarch64") => (
            "windows-arm/cli_windows_arm64.exe",
            "04dcd41f2356e2ce9f63b1735ea1f2c325dace717b5c1bbaa5666030db88baa0",
        ),
        _ => return None,
    };
    let raw_executable = os == "windows";
    Some(Release {
        package: "antigravity",
        version: "1.5.32",
        digest,
        entry: if raw_executable {
            "antigravity.exe"
        } else {
            "antigravity"
        },
        node: false,
        google: Some(GoogleAsset {
            path,
            raw_executable,
        }),
    })
}

fn release(agent: Agent) -> Option<Release> {
    // Pin immutable artifacts instead of trusting a mutable `latest` tag to choose executable code.
    let (package, version, digest) = match agent {
        Agent::Codex => (
            "@agentclientprotocol/codex-acp",
            "2.16.1",
            "N37j29uZeTTd56RZEIkAAMUy8ptRGstpopBOQAg6dVdlJcdp2DLsNSfa+SUw4EFcalQhJg75ZOOxd8xjvpn7uw==",
        ),
        Agent::Claude => (
            "@agentclientprotocol/claude-agent-acp",
            "0.118.1",
            "n7NQAQufMt8U+TGohmFpx+0/fc4SOXblDUxc+PoDphCwYKKgjw+pdiHk5tpHmldLFnaUwhAOT5uXBFS3NnCDRA==",
        ),
        Agent::OpenCode => {
            let (package, digest) = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("macos", "aarch64") => (
                    "opencode-darwin-arm64",
                    "GZjEsOTlr/e8fUF+lsFtTJGNIyHfUZcN9+iN6uXAbsH6t1PJABZrWE+5Lu2raX7g/EUXXCCB9NJ9L0AyMcWkKA==",
                ),
                ("macos", "x86_64") => (
                    "opencode-darwin-x64-baseline",
                    "UkAI+p9HgDEnAlCOBLTAIqN4gW2+7yBEJxlNeioI1393n9RuMpJlHcOscvJG6yZn+wRRaFlSN2ct4sSLHGMhBQ==",
                ),
                ("linux", "aarch64") => (
                    "opencode-linux-arm64",
                    "WnlZe6BgxKMeauniWrfiKNSq2tkz4FGwAdsBMeN5WPwsxURVu6Qm2eQuv1SvmJYGEmNKxyVfX3m1worvcP+c9Q==",
                ),
                ("linux", "x86_64") => (
                    "opencode-linux-x64-baseline",
                    "514i1cj8ZGcgQKXg3EqAe2YVV5ID7EK3u6LuIqsSPhpVnWDwWjiJejYzhOWHbRMYpfbVbt6DHabs9BUbwHn7zg==",
                ),
                ("windows", "aarch64") => (
                    "opencode-windows-arm64",
                    "vs0YKh09rQyDcr5bro3WL3MewGVT5EuPr990RtJFMk7o1fmUeGHAMlpMn42m50GsQpBEjRhG6JWbP5QEp7Mpvw==",
                ),
                ("windows", "x86_64") => (
                    "opencode-windows-x64-baseline",
                    "oUE9xI2iSucbdg4agPyQZeEpR3Ma06I2cchvWi6tUujSFAiLj4WjkYfMSxNRjIwOkVhDQ3Sh840bweMzRTExNg==",
                ),
                _ => return None,
            };
            return Some(Release {
                package,
                version: "1.19.6",
                digest,
                entry: if cfg!(windows) {
                    "bin/opencode.exe"
                } else {
                    "bin/opencode"
                },
                node: false,
                google: None,
            });
        }
        Agent::Antigravity => {
            return antigravity_update(std::env::consts::OS, std::env::consts::ARCH);
        }
    };
    Some(Release {
        package,
        version,
        digest,
        entry: "dist/index.js",
        node: true,
        google: None,
    })
}

fn root(agent: Agent) -> PathBuf {
    crate::headless::config_dir()
        .join("acp-adapters")
        .join("updates")
        .join(agent.name())
}

impl Release {
    fn path(self, root: &Path) -> PathBuf {
        root.join(self.version)
    }

    fn entry(self, target: &Path) -> PathBuf {
        if self.node {
            target
                .join("node_modules")
                .join(self.package)
                .join(self.entry)
        } else {
            target.join(self.entry)
        }
    }

    fn installed(self, target: &Path) -> Option<PathBuf> {
        let entry = self.entry(target);
        (read_small(&target.join(STAMP), 128).as_deref() == Some(self.digest) && entry.is_file())
            .then_some(entry)
    }
}

fn read_small(path: &Path, max: u64) -> Option<String> {
    let mut contents = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(max)
        .read_to_string(&mut contents)
        .ok()?;
    Some(contents)
}

pub(super) async fn launcher(agent: Agent) -> Result<Option<Launcher>, String> {
    let Some(release) = release(agent) else {
        return Ok(None);
    };
    let Some(entry) = release.installed(&release.path(&root(agent))) else {
        return Ok(None);
    };
    let mut launcher = if release.node {
        let mut launcher = node_runtime::ensure().await?;
        launcher.arguments = vec![entry.into_os_string()];
        launcher
    } else {
        Launcher::at(entry)
    };
    launcher
        .arguments
        .extend(agent.package_args().iter().map(std::ffi::OsString::from));
    if release.google.is_some() {
        launcher
            .arguments
            .extend(["acp".into(), "--process-per-session".into()]);
    }
    launcher.managed_version = Some(release.version);
    Ok(Some(launcher))
}

fn safe_version(value: &Value) -> Option<&str> {
    let version = value.as_str()?;
    (!version.is_empty()
        && version.len() <= 48
        && version.as_bytes()[0].is_ascii_digit()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
    .then_some(version)
}

async fn external(agent: Agent) -> bool {
    match agent {
        Agent::Antigravity => Launcher::find_antigravity().is_some(),
        Agent::OpenCode => Launcher::find_opencode().await.is_some(),
        _ => false,
    }
}

pub(super) async fn status(agent: Agent, active: Option<Arc<Connection>>) -> Value {
    let active_version = active.as_ref().and_then(|c| {
        c.launcher.managed_version.map(str::to_owned).or_else(|| {
            let initialize = c.initialize.lock().ok()?;
            safe_version(&initialize["agentInfo"]["version"]).map(str::to_owned)
        })
    });
    if external(agent).await {
        return json!({"source":"external","active_version":active_version});
    }
    let approved = release(agent);
    let installed = approved.filter(|r| r.installed(&r.path(&root(agent))).is_some());
    let available = approved.filter(|_| installed.is_none());
    let default_version = if agent == Agent::Antigravity {
        antigravity::release().map(|_| antigravity::AGY_VERSION)
    } else {
        Some(agent.baseline_version())
    };
    let installed_version = installed.map(|r| r.version).or_else(|| {
        (agent == Agent::Antigravity && antigravity::managed_installed())
            .then_some(antigravity::AGY_VERSION)
    });
    json!({"source":if default_version.is_some() || approved.is_some() { "managed" } else { "unsupported" },"default_version":default_version,"installed_version":installed_version,"active_version":active_version,"update_version":available.map(|r| r.version)})
}

pub(super) async fn update(agent: Agent, version: &str) -> Result<(), String> {
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = INSTALL.lock().await;
    let release = release(agent)
        .filter(|r| r.version == version)
        .ok_or("No such approved ACP adapter update")?;
    if external(agent).await {
        return Err("Externally managed ACP adapters cannot be updated by Float".into());
    }
    let basename = release
        .package
        .rsplit('/')
        .next()
        .unwrap_or(release.package);
    let url = if let Some(google) = release.google {
        format!(
            "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.32-6473668667244544/{}",
            google.path
        )
    } else {
        format!(
            "{REGISTRY}/{}/-/{basename}-{}.tgz",
            release.package, release.version
        )
    };
    let npm = if release.node {
        let launcher = node_runtime::ensure().await?;
        let npm = launcher
            .arguments
            .first()
            .map(PathBuf::from)
            .ok_or("Cannot resolve the private npm runtime")?
            .with_file_name("npm-cli.js");
        if !npm.is_file() {
            return Err("Cannot resolve the private npm runtime".into());
        }
        Some((launcher.executable, npm))
    } else {
        None
    };
    install(&root(agent), release, &url, npm).await
}

async fn install(
    root: &Path,
    release: Release,
    url: &str,
    npm: Option<(PathBuf, PathBuf)>,
) -> Result<(), String> {
    let target = release.path(root);
    if release.installed(&target).is_some() {
        return Ok(());
    }
    if target.symlink_metadata().is_ok() {
        return Err("The ACP update directory already exists but is incomplete".into());
    }
    std::fs::create_dir_all(root).map_err(|_| "Cannot create the ACP update directory")?;
    let stage =
        tempfile::tempdir_in(root).map_err(|_| "Cannot create the ACP update staging directory")?;
    let archive = stage.path().join("release.tgz");
    download(release, url, &archive).await?;
    if release.node {
        let (node, npm) = npm.ok_or("Missing npm runtime for the ACP update")?;
        install_dependencies(stage.path(), &node, &npm).await?;
        let manifest = stage
            .path()
            .join("node_modules")
            .join(release.package)
            .join("package.json");
        let package: Value = serde_json::from_str(
            &read_small(&manifest, 64 * 1024).ok_or("Missing ACP package manifest")?,
        )
        .map_err(|_| "Invalid ACP package manifest")?;
        if package["name"] != release.package || package["version"] != release.version {
            return Err("The ACP package identity did not match the approved release".into());
        }
    } else {
        let entry = release.entry(stage.path());
        tokio::task::spawn_blocking(move || {
            if release.google.is_some_and(|g| g.raw_executable) {
                return std::fs::rename(&archive, &entry)
                    .map_err(|_| "Cannot store the Antigravity executable".to_owned());
            }
            let relative = if release.google.is_some() {
                PathBuf::from(release.entry)
            } else {
                Path::new("package").join(release.entry)
            };
            extract_native(&archive, &entry, &relative)?;
            std::fs::remove_file(&archive)
                .map_err(|_| "Cannot clear the temporary ACP download".to_owned())
        })
        .await
        .map_err(|_| "ACP extraction was interrupted")??;
    }
    if !release.entry(stage.path()).is_file() {
        return Err("The ACP update is missing its entry point".into());
    }
    std::fs::write(stage.path().join(STAMP), release.digest)
        .map_err(|_| "Cannot record the ACP update")?;
    std::fs::rename(stage.path(), &target).map_err(|_| "Cannot activate the ACP update")?;
    release
        .installed(&target)
        .map(|_| ())
        .ok_or_else(|| "The ACP update could not be read back".into())
}

async fn download(release: Release, url: &str, archive: &Path) -> Result<(), String> {
    use tokio::io::AsyncWriteExt as _;
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Cannot prepare ACP download")?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| "Cannot download the ACP update")?;
    let mut file = tokio::fs::File::create(archive)
        .await
        .map_err(|_| "Cannot store the ACP download")?;
    let mut sha512 = Sha512::new();
    let mut sha256 = Sha256::new();
    let mut bytes = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Cannot download the ACP update")?
    {
        bytes += chunk.len() as u64;
        if bytes > MAX_ARCHIVE_BYTES {
            return Err("The ACP update is unexpectedly large".into());
        }
        if release.google.is_some() {
            sha256.update(&chunk);
        } else {
            sha512.update(&chunk);
        }
        file.write_all(&chunk)
            .await
            .map_err(|_| "Cannot store the ACP download")?;
    }
    file.flush()
        .await
        .map_err(|_| "Cannot store the ACP download")?;
    let digest = if release.google.is_some() {
        format!("{:x}", sha256.finalize())
    } else {
        base64::engine::general_purpose::STANDARD.encode(sha512.finalize())
    };
    if digest != release.digest {
        return Err("The ACP update failed its integrity check".into());
    }
    Ok(())
}

async fn install_dependencies(stage: &Path, node: &Path, npm: &Path) -> Result<(), String> {
    let mut command = tokio::process::Command::new(node);
    process::hide_console(command.as_std_mut());
    command.env_clear();
    // Windows needs its system directory for process creation. npm gets no user's settings/tokens.
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    command
        .env("HOME", stage)
        .env("USERPROFILE", stage)
        .env("TMPDIR", stage)
        .env("TEMP", stage)
        .arg(npm)
        .args([
            "install",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--no-save",
            "--no-package-lock",
            "--global=false",
            "--bin-links=false",
        ])
        .arg(format!("--registry={REGISTRY}"))
        .arg("--userconfig")
        .arg(stage.join("empty.user.npmrc"))
        .arg("--globalconfig")
        .arg(stage.join("empty.global.npmrc"))
        .arg("--cache")
        .arg(stage.join("npm-cache"))
        .arg("--prefix")
        .arg(stage)
        .arg("./release.tgz")
        .current_dir(stage)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(240), command.status())
        .await
        .map_err(|_| "Installing ACP dependencies timed out")?
        .map_err(|_| "Cannot start the ACP update installer")?;
    if !status.success() {
        return Err("Cannot install the ACP update dependencies".into());
    }
    std::fs::remove_dir_all(stage.join("npm-cache"))
        .map_err(|_| "Cannot clear the temporary ACP npm cache")?;
    std::fs::remove_file(stage.join("release.tgz"))
        .map_err(|_| "Cannot clear the temporary ACP download")?;
    Ok(())
}

fn extract_native(archive: &Path, entry: &Path, expected: &Path) -> Result<(), String> {
    let error = |_| "Cannot extract the ACP adapter";
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(archive).map_err(error)?,
    ));
    for item in tar.entries().map_err(error)? {
        let mut item = item.map_err(error)?;
        if item.path().map_err(error)?.as_ref() != expected {
            continue;
        }
        if !item.header().entry_type().is_file() || !(1..=400 * 1024 * 1024).contains(&item.size())
        {
            return Err("Invalid executable in ACP update archive".into());
        }
        let parent = entry.parent().ok_or("Invalid ACP executable path")?;
        std::fs::create_dir_all(parent).map_err(error)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o700);
        }
        let mut file = options.open(entry).map_err(error)?;
        std::io::copy(&mut item, &mut file).map_err(error)?;
        file.flush().map_err(error)?;
        return Ok(());
    }
    Err("The approved archive does not contain the ACP executable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn serve_once(body: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/release", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
                assert!(request.len() <= 16 * 1024);
            }
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            stream.write_all(&body).await.unwrap();
        });
        (url, task)
    }

    #[tokio::test]
    async fn verified_native_update_is_staged_and_published_without_replacing_an_old_adapter() {
        let fixture = b"mock ACP adapter; never executed";
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(fixture.len() as u64);
        archive
            .append_data(&mut header, "package/bin/fixture", &fixture[..])
            .unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let pin = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&bytes));
        let release = Release {
            package: "fixture",
            version: "2.0.0",
            digest: Box::leak(pin.into_boxed_str()),
            entry: "bin/fixture",
            node: false,
            google: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("1.0.0");
        std::fs::write(&old, b"old process bytes").unwrap();
        let (bad, server) = serve_once(vec![1, 2, 3]).await;
        assert!(
            install(dir.path(), release, &bad, None)
                .await
                .unwrap_err()
                .contains("integrity")
        );
        server.await.unwrap();
        assert!(!release.path(dir.path()).exists());
        let (url, server) = serve_once(bytes).await;
        install(dir.path(), release, &url, None).await.unwrap();
        server.await.unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"old process bytes");
        let installed = release.installed(&release.path(dir.path())).unwrap();
        assert_eq!(std::fs::read(installed).unwrap(), fixture);
        // Idempotent even though the one-shot fixture server is gone.
        install(dir.path(), release, &url, None).await.unwrap();
    }

    #[test]
    fn antigravity_has_digest_pins_for_both_archive_and_native_executable() {
        let mac = antigravity_update("macos", "aarch64").unwrap();
        let win = antigravity_update("windows", "aarch64").unwrap();
        assert!(!mac.google.unwrap().raw_executable);
        assert!(win.google.unwrap().raw_executable);
        for release in [mac, win] {
            assert_eq!(release.digest.len(), 64);
            assert!(release.digest.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert!(antigravity_update("linux", "unrecognized").is_none());
    }
}
