use super::{UpdateError, VerifiedPackage, archive};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tauri::Runtime;

const PACKAGE: &str = "float-daw";
const PKEXEC: &str = "/usr/bin/pkexec";
const APT_GET: &str = "/usr/bin/apt-get";
/// Runs as root. The verified package lies where this user's processes can change it, so
/// root checks a private copy and installs that. apt, unlike dpkg, also installs new
/// dependencies.
const INSTALL_DEB: &str = r#"set -e
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
chmod 755 "$dir"
cp "$1" "$dir/float-daw.deb"
echo "$2  $dir/float-daw.deb" | sha256sum -c --status
apt-get install -y "$dir/float-daw.deb""#;

pub(super) enum Target {
    /// Installed by dpkg into `/usr`. Replacing it needs the system's authorization prompt.
    Deb,
    /// The extracted portable directory, replaced with the user's own permissions.
    Portable(PathBuf),
}

impl Target {
    pub(super) fn key(&self) -> &'static str {
        match self {
            Self::Deb => "linux-x86_64-deb",
            Self::Portable(_) => "linux-x86_64-portable",
        }
    }
}

pub(super) fn install_target() -> Result<Target, UpdateError> {
    if !cfg!(target_arch = "x86_64") {
        return Err(UpdateError::Unsupported);
    }
    let exe = std::env::current_exe().map_err(|_| UpdateError::Unsupported)?;
    if exe == Path::new("/usr/bin/float-desktop") {
        let usable = Path::new(PKEXEC).is_file()
            && Path::new(APT_GET).is_file()
            && installed_version().is_some();
        return usable
            .then_some(Target::Deb)
            .ok_or(UpdateError::Unsupported);
    }
    let dir = exe.parent().ok_or(UpdateError::Unsupported)?;
    if dir.starts_with("/usr") || !is_portable_layout(dir) {
        return Err(UpdateError::Unsupported);
    }
    Ok(Target::Portable(dir.to_path_buf()))
}

/// The layout written by `scripts/package-linux.sh`.
fn is_portable_layout(dir: &Path) -> bool {
    ["float-desktop", "floatctl", "float-plugin-host"]
        .iter()
        .all(|name| dir.join(name).is_file())
        && dir.join("factory").is_dir()
        && dir.join("third-party").is_dir()
}

fn output(command: &mut Command) -> Option<String> {
    let output = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn installed_version() -> Option<String> {
    let status = output(Command::new("/usr/bin/dpkg-query").args([
        "-W",
        "-f=${db:Status-Status} ${Version}",
        PACKAGE,
    ]))?;
    status.strip_prefix("installed ").map(str::to_owned)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn stage_deb(
    package: &VerifiedPackage,
    version: &str,
) -> Result<(tempfile::TempDir, PathBuf), UpdateError> {
    let staging = tempfile::Builder::new()
        .prefix("float-update-")
        .tempdir()
        .map_err(|_| UpdateError::InstallFailed)?;
    let deb = staging.path().join("float-daw.deb");
    std::fs::write(&deb, &package.0).map_err(|_| UpdateError::InstallFailed)?;
    for (field, expected) in [
        ("Package", PACKAGE),
        ("Version", version),
        ("Architecture", "amd64"),
    ] {
        let actual = output(
            Command::new("/usr/bin/dpkg-deb")
                .arg("-f")
                .arg(&deb)
                .arg(field),
        );
        if actual.as_deref() != Some(expected) {
            return Err(UpdateError::SignatureFailed);
        }
    }
    Ok((staging, deb))
}

/// Moves files the user put in the portable directory back from the replaced copy.
/// Returns false when something is left behind; the old copy must then be kept.
fn restore_user_entries(installed: &Path, replaced: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(replaced) else {
        return false;
    };
    let mut complete = true;
    for entry in entries {
        complete &= entry.is_ok_and(|entry| {
            let target = installed.join(entry.file_name());
            std::fs::symlink_metadata(&target).is_ok()
                || std::fs::rename(entry.path(), target).is_ok()
        });
    }
    complete
}

pub(super) fn apply<R: Runtime>(
    app: &tauri::AppHandle<R>,
    target: &Target,
    package: VerifiedPackage,
    version: &str,
) -> Result<(), UpdateError> {
    match target {
        Target::Deb => {
            let (staging, deb) = stage_deb(&package, version)?;
            let digest = hex(&Sha256::digest(&package.0));
            super::install_and_exit(
                app,
                move || {
                    // apt also fails for unrelated broken packages, so ask dpkg for the result.
                    let _ = Command::new(PKEXEC)
                        .args(["/bin/sh", "-c", INSTALL_DEB, "float-daw-update"])
                        .arg(&deb)
                        .arg(&digest)
                        .stdin(Stdio::null())
                        .status();
                    // After the restart request the process can exit before removing it.
                    drop(staging);
                    if installed_version().as_deref() == Some(version) {
                        Ok(())
                    } else {
                        Err(UpdateError::InstallFailed)
                    }
                },
                tauri::AppHandle::request_restart,
            )
        }
        Target::Portable(dir) => {
            let root = format!("float-daw-{version}-linux-amd64");
            let (staging, staged) = archive::stage(package, dir, |name| name == OsStr::new(&root))?;
            if !is_portable_layout(&staged) {
                return Err(UpdateError::InstallFailed);
            }
            super::install_and_exit(
                app,
                || {
                    let cwd = std::env::current_dir();
                    archive::exchange(dir, &staged)?;
                    if !restore_user_entries(dir, &staged) {
                        let _ = staging.keep();
                    }
                    // A working directory inside the installation moved away with the old
                    // copy. The restart resolves relative launch arguments against it.
                    if let Ok(cwd) = cwd {
                        let _ = std::env::set_current_dir(cwd);
                    }
                    Ok(())
                },
                tauri::AppHandle::request_restart,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_update_keeps_files_the_user_put_in_the_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = tmp.path().join("installed");
        let replaced = tmp.path().join("replaced");
        for (dir, version) in [(&installed, "new"), (&replaced, "old")] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("float-desktop"), version).unwrap();
        }
        std::fs::write(replaced.join("song.floatproj"), "song").unwrap();
        assert!(restore_user_entries(&installed, &replaced));
        let read = |name| std::fs::read_to_string(installed.join(name)).unwrap();
        assert_eq!(read("float-desktop"), "new");
        assert_eq!(read("song.floatproj"), "song");
    }
}
