use super::{UpdateError, VerifiedPackage, archive};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tauri::Runtime;

pub(super) struct Target {
    bundle: PathBuf,
}

impl Target {
    pub(super) fn key(&self) -> &'static str {
        if cfg!(target_arch = "aarch64") {
            "darwin-aarch64"
        } else {
            "darwin-x86_64"
        }
    }
}

pub(super) fn install_target() -> Result<Target, UpdateError> {
    let exe = std::env::current_exe().map_err(|_| UpdateError::Unsupported)?;
    let macos = exe.parent().filter(|p| p.ends_with("MacOS"));
    let contents = macos
        .and_then(Path::parent)
        .filter(|p| p.ends_with("Contents"));
    let bundle = contents
        .and_then(Path::parent)
        .filter(|p| p.extension() == Some(OsStr::new("app")))
        .ok_or(UpdateError::Unsupported)?;
    if bundle
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
        || bundle.starts_with("/Volumes")
        || !std::fs::symlink_metadata(bundle).is_ok_and(|m| m.is_dir())
    {
        return Err(UpdateError::Unsupported);
    }
    Ok(Target {
        bundle: bundle.to_path_buf(),
    })
}

fn stage_package(
    package: VerifiedPackage,
    bundle: &Path,
    executable: &OsStr,
    identifier: &str,
    version: &str,
) -> Result<(tempfile::TempDir, PathBuf), UpdateError> {
    let (staging, staged) = archive::stage(package, bundle, |name| {
        Path::new(name).extension() == Some(OsStr::new("app"))
    })?;
    let plist = plist::Value::from_file(staged.join("Contents/Info.plist"))
        .map_err(|_| UpdateError::InstallFailed)?;
    let info = plist.as_dictionary().ok_or(UpdateError::InstallFailed)?;
    let field = |key| info.get(key).and_then(plist::Value::as_string);
    // The Tauri signature covers the archive bytes, including this actual bundle version.
    // An old valid signature with fresh unsigned release metadata cannot cause a downgrade.
    if field("CFBundleIdentifier") != Some(identifier)
        || field("CFBundleShortVersionString") != Some(version)
        || field("CFBundleExecutable").map(OsStr::new) != Some(executable)
    {
        return Err(UpdateError::SignatureFailed);
    }
    let binary = staged.join("Contents/MacOS").join(executable);
    let valid_arch = matches_native_macho(&binary);
    let valid_bundle = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&staged)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !valid_arch || !valid_bundle {
        return Err(UpdateError::InstallFailed);
    }
    Ok((staging, staged))
}

fn matches_native_macho(binary: &Path) -> bool {
    use std::io::Read;
    // Our distribution builds are thin 64-bit Mac binaries. Read only the magic
    // and CPU type; `codesign` separately checks the complete code and resources.
    // Unlike lipo, this does not require Xcode Command Line Tools on customer Macs.
    let mut head = [0u8; 8];
    let read = std::fs::File::open(binary).and_then(|mut file| file.read_exact(&mut head));
    let cpu = if cfg!(target_arch = "aarch64") {
        0x0100_000cu32
    } else {
        0x0100_0007
    };
    read.is_ok() && head[..4] == [0xcf, 0xfa, 0xed, 0xfe] && head[4..] == cpu.to_le_bytes()
}

pub(super) fn apply<R: Runtime>(
    app: &tauri::AppHandle<R>,
    target: &Target,
    package: VerifiedPackage,
    version: &str,
) -> Result<(), UpdateError> {
    let exe = std::env::current_exe().map_err(|_| UpdateError::InstallFailed)?;
    let executable = exe.file_name().ok_or(UpdateError::InstallFailed)?;
    let (staging, staged) = stage_package(
        package,
        &target.bundle,
        executable,
        &app.config().identifier,
        version,
    )?;
    super::install_and_exit(
        app,
        move || {
            archive::exchange(&target.bundle, &staged)?;
            // Remove the old copy now: after the restart request the process can exit first.
            drop(staging);
            Ok(())
        },
        // Tauri delivers RunEvent::Exit (normal editor/server/project cleanup) before relaunch.
        tauri::AppHandle::request_restart,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_signed_bundle_whose_embedded_version_differs_from_the_offer() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = tmp.path().join("installed.app");
        let contents = tmp.path().join("fixture.app/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        plist::to_file_xml(
            contents.join("Info.plist"),
            &std::collections::BTreeMap::from([
                ("CFBundleIdentifier", "com.floatdaw.desktop"),
                ("CFBundleExecutable", "float-desktop"),
                ("CFBundleShortVersionString", "0.4.0"),
            ]),
        )
        .unwrap();
        let package = archive::fixture(&tmp.path().join("fixture.app"), "fixture.app");
        assert!(matches!(
            stage_package(
                package,
                &installed,
                OsStr::new("float-desktop"),
                "com.floatdaw.desktop",
                "0.5.0"
            ),
            Err(UpdateError::SignatureFailed)
        ));
        assert!(!installed.exists());
    }
}
