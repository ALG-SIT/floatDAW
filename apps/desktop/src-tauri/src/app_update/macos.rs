use super::{UpdateError, VerifiedPackage};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};
use tauri::{Manager, Runtime};

pub(super) fn install_target() -> Result<PathBuf, UpdateError> {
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
    Ok(bundle.to_path_buf())
}

fn stage_package(
    package: VerifiedPackage,
    bundle: &Path,
    executable: &OsStr,
    identifier: &str,
    version: &str,
) -> Result<(tempfile::TempDir, PathBuf), UpdateError> {
    let parent = bundle.parent().ok_or(UpdateError::InstallFailed)?;
    let staging = tempfile::Builder::new()
        .prefix(".float-update-")
        .tempdir_in(parent)
        .map_err(|_| UpdateError::InstallFailed)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(package.0.as_slice()));
    let mut root = None;
    let mut expanded = 0u64;
    for entry in archive.entries().map_err(|_| UpdateError::InstallFailed)? {
        let mut entry = entry.map_err(|_| UpdateError::InstallFailed)?;
        let path = entry
            .path()
            .map_err(|_| UpdateError::InstallFailed)?
            .into_owned();
        let mut components = path.components();
        let Some(std::path::Component::Normal(name)) = components.next() else {
            return Err(UpdateError::InstallFailed);
        };
        if Path::new(name).extension() != Some(OsStr::new("app"))
            || components.any(|c| !matches!(c, std::path::Component::Normal(_)))
            || !entry.header().entry_type().is_file() && !entry.header().entry_type().is_dir()
        {
            return Err(UpdateError::InstallFailed);
        }
        let staged = staging.path().join(name);
        if root.get_or_insert_with(|| staged.clone()) != &staged {
            return Err(UpdateError::InstallFailed);
        }
        expanded = expanded
            .checked_add(entry.size())
            .filter(|n| *n <= 1024 * 1024 * 1024)
            .ok_or(UpdateError::InstallFailed)?;
        if !entry
            .unpack_in(staging.path())
            .map_err(|_| UpdateError::InstallFailed)?
        {
            return Err(UpdateError::InstallFailed);
        }
    }
    let staged = root.ok_or(UpdateError::InstallFailed)?;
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

fn exchange(bundle: &Path, staged: &Path) -> Result<(), UpdateError> {
    // One OS operation: on failure the old application remains in place. No privileged
    // installer, shell interpolation, or removal of the old bundle before replacement.
    renameat_with(CWD, bundle, CWD, staged, RenameFlags::EXCHANGE)
        .map_err(|_| UpdateError::InstallFailed)
}

pub(super) fn apply_worker<R: Runtime>(
    app: tauri::AppHandle<R>,
    bundle: &Path,
    package: VerifiedPackage,
    version: &str,
) -> Result<(), UpdateError> {
    let exe = std::env::current_exe().map_err(|_| UpdateError::InstallFailed)?;
    let executable = exe.file_name().ok_or(UpdateError::InstallFailed)?;
    let (_staging, staged) = stage_package(
        package,
        bundle,
        executable,
        &app.config().identifier,
        version,
    )?;
    if let Some(runtime) = app.try_state::<Arc<crate::DesktopRuntime>>() {
        let lease = crate::acquire_project_transition(&app, &runtime)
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
        exchange(bundle, &staged)?;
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
        exchange(bundle, &staged)?;
        // Keep project selection closed until the process exits.
        startup.phase = crate::StartupPhase::Loading;
    }
    app.state::<Arc<crate::CloseInProgress>>()
        .approved
        .store(true, std::sync::atomic::Ordering::Release);
    // Tauri delivers RunEvent::Exit (normal editor/server/project cleanup) before relaunch.
    app.request_restart();
    Ok(())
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
        // Build the same root layout that Tauri uses. The VerifiedPackage constructor
        // stands in for the separate Minisign check, not for any of the archive checks.
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(gzip);
        archive.follow_symlinks(false);
        archive
            .append_dir_all("fixture.app", tmp.path().join("fixture.app"))
            .unwrap();
        let package = VerifiedPackage(archive.into_inner().unwrap().finish().unwrap());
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

    #[test]
    fn exchanges_only_when_both_bundle_paths_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let installed = tmp.path().join("old.app");
        let staged = tmp.path().join("new.app");
        std::fs::create_dir(&installed).unwrap();
        std::fs::write(installed.join("version"), "old").unwrap();
        assert_eq!(
            exchange(&installed, &staged),
            Err(UpdateError::InstallFailed)
        );
        assert_eq!(
            std::fs::read_to_string(installed.join("version")).unwrap(),
            "old"
        );
        std::fs::create_dir(&staged).unwrap();
        std::fs::write(staged.join("version"), "new").unwrap();
        exchange(&installed, &staged).unwrap();
        assert_eq!(
            std::fs::read_to_string(installed.join("version")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(staged.join("version")).unwrap(),
            "old"
        );
    }
}
