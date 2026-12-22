use super::{UpdateError, VerifiedPackage};
use std::{
    fs::File,
    io::Read,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tauri::{Manager, Runtime};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Float DAW";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FILE_SHARE_READ: u32 = 1;

pub(super) struct Target {
    /// Selects the same installation in our `installMode: both` installer.
    scope: &'static str,
}

impl Target {
    pub(super) fn key(&self) -> &'static str {
        "windows-x86_64"
    }
}

pub(super) fn install_target() -> Result<Target, UpdateError> {
    if !cfg!(target_arch = "x86_64") {
        return Err(UpdateError::Unsupported);
    }
    let exe = std::env::current_exe().map_err(|_| UpdateError::Unsupported)?;
    let dir = exe.parent().ok_or(UpdateError::Unsupported)?;
    // Only the NSIS installer registers this key. An MSI installation has a product code
    // key instead, and running the other installer type would leave two copies.
    let registered = |root: &Key| {
        root.open(UNINSTALL_KEY)
            .and_then(|key| key.get_string("InstallLocation"))
            .is_ok_and(|location| same_directory(&location, dir))
    };
    let scope = if registered(CURRENT_USER) {
        "/CurrentUser"
    } else if registered(LOCAL_MACHINE) {
        "/AllUsers"
    } else {
        return Err(UpdateError::Unsupported);
    };
    Ok(Target { scope })
}

fn same_directory(registered: &str, dir: &Path) -> bool {
    let registered = Path::new(registered.trim_matches('"'));
    match (registered.canonicalize(), dir.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Command line of the Tauri NSIS installer: passive, update, restart.
fn installer_arguments(scope: &str, launch_args: &[std::ffi::OsString]) -> String {
    let mut line = format!("{scope} /P /UPDATE /R");
    // NSIS starts a new option at `/`, and it has no escape for quotes. Reopen the launch
    // document only when it can be passed on unchanged; otherwise start at the hub.
    let args: Option<Vec<&str>> = launch_args
        .iter()
        .map(|arg| {
            arg.to_str()
                .filter(|arg| !arg.contains(['/', '"']) && !arg.ends_with('\\'))
        })
        .collect();
    if let Some(args) = args.filter(|args| !args.is_empty()) {
        // NSIS removes one pair of quotes around the whole value, so add a pair for it.
        // Otherwise a path with spaces reaches the new version split.
        line.push_str(&format!(" /ARGS \"\"{}\"\"", args.join("\" \"")));
    }
    line
}

/// One fixed location, so an installer that could not be deleted while it was running is
/// replaced by the next update instead of accumulating.
///
/// The returned handle denies writing and deleting. The installer may run elevated, so the
/// verified bytes must stay in place while the elevation prompt is open.
fn stage_installer(package: &VerifiedPackage) -> Result<(PathBuf, File), UpdateError> {
    let dir = std::env::temp_dir().join("float-daw-update");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|_| UpdateError::InstallFailed)?;
    }
    std::fs::create_dir(&dir).map_err(|_| UpdateError::InstallFailed)?;
    let setup = dir.join("float-daw-setup.exe");
    std::fs::write(&setup, &package.0).map_err(|_| UpdateError::InstallFailed)?;
    let mut held = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&setup)
        .map_err(|_| UpdateError::InstallFailed)?;
    let mut staged = Vec::with_capacity(package.0.len());
    held.read_to_end(&mut staged)
        .map_err(|_| UpdateError::InstallFailed)?;
    if staged != package.0 {
        return Err(UpdateError::SignatureFailed);
    }
    Ok((setup, held))
}

/// Starts the installer through the shell, which shows the elevation prompt when needed.
/// CreateProcess cannot do that, and declining the prompt is reported as a failure here.
fn start_installer(setup: &Path, arguments: &str, elevate: bool) -> Result<(), UpdateError> {
    let system = std::env::var_os("SystemRoot").ok_or(UpdateError::InstallFailed)?;
    Command::new(Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$ErrorActionPreference='Stop'; \
             $verb = @{}; if ($env:FLOAT_SETUP_ELEVATE -eq '1') { $verb.Verb = 'RunAs' }; \
             Start-Process -FilePath $env:FLOAT_SETUP -ArgumentList $env:FLOAT_SETUP_ARGS @verb",
        ])
        .env("FLOAT_SETUP", setup)
        .env("FLOAT_SETUP_ARGS", arguments)
        .env("FLOAT_SETUP_ELEVATE", if elevate { "1" } else { "0" })
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
        .then_some(())
        .ok_or(UpdateError::InstallFailed)
}

pub(super) fn apply<R: Runtime>(
    app: &tauri::AppHandle<R>,
    target: &Target,
    package: VerifiedPackage,
    _version: &str,
) -> Result<(), UpdateError> {
    // The signed asset name already binds these bytes to the offered version.
    let (setup, held) = stage_installer(&package)?;
    let launch_args = app.env().args_os;
    let arguments = installer_arguments(target.scope, launch_args.get(1..).unwrap_or_default());
    super::install_and_exit(
        app,
        || {
            // The installer only asks administrators for elevation by itself.
            start_installer(&setup, &arguments, target.scope == "/AllUsers")?;
            // Keep the file unchanged until this process has exited.
            std::mem::forget(held);
            Ok(())
        },
        // The installer waits for this process (windows/installer-hooks.nsh), replaces the
        // files and starts the new version.
        |app| app.exit(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_only_launch_arguments_nsis_can_pass_unchanged() {
        let line = |args: &[&str]| {
            installer_arguments(
                "/CurrentUser",
                &args.iter().map(Into::into).collect::<Vec<_>>(),
            )
        };
        let base = "/CurrentUser /P /UPDATE /R";
        assert_eq!(line(&[]), base);
        assert_eq!(
            line(&[r"C:\My Songs\a.floatproj"]),
            format!(r#"{base} /ARGS ""C:\My Songs\a.floatproj"""#)
        );
        assert_eq!(
            line(&[r"C:\My Songs\a.floatproj", "--no-audio"]),
            format!(r#"{base} /ARGS ""C:\My Songs\a.floatproj" "--no-audio"""#)
        );
        assert_eq!(line(&["C:/a.floatproj"]), base);
        assert_eq!(line(&["a\" /D=x"]), base);
    }
}
