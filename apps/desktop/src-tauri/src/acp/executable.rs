//! Resolve npm for GUI launches, without changing the application's environment.
use std::{ffi::OsString, path::PathBuf};

#[derive(Clone)]
pub(super) struct Launcher {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub path: OsString,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn opencode_binary_name() -> &'static str {
    if cfg!(windows) {
        "opencode.exe"
    } else {
        "opencode"
    }
}

fn find_first_existing(dir: &std::path::Path, names: &[&str]) -> Option<PathBuf> {
    for name in names {
        let path = dir.join(name);
        if path.is_file() {
            return Some(if path.is_absolute() {
                path
            } else {
                std::env::current_dir().unwrap_or_default().join(path)
            });
        }
    }
    None
}

pub(super) fn find_in_zed_registry(registry_dir: &std::path::Path) -> Option<PathBuf> {
    if !registry_dir.is_dir() {
        return None;
    }
    let target = if cfg!(windows) {
        "agy_acp_server.exe"
    } else {
        "agy_acp_server.par"
    };
    let mut entries = std::fs::read_dir(registry_dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect::<Vec<_>>();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries.into_iter().rev() {
        let binary = entry.path().join(target);
        if binary.is_file() {
            return Some(if binary.is_absolute() {
                binary
            } else {
                std::env::current_dir().unwrap_or_default().join(binary)
            });
        }
    }
    None
}

fn zed_registry_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| {
                p.join("Zed")
                    .join("external_agents")
                    .join("registry")
                    .join("antigravity-acp")
            })
    }
    #[cfg(target_os = "macos")]
    {
        home_dir().map(|h| {
            h.join("Library")
                .join("Application Support")
                .join("Zed")
                .join("external_agents")
                .join("registry")
                .join("antigravity-acp")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
            Some(
                xdg.join("zed")
                    .join("external_agents")
                    .join("registry")
                    .join("antigravity-acp"),
            )
        } else {
            home_dir().map(|h| {
                h.join(".local")
                    .join("share")
                    .join("zed")
                    .join("external_agents")
                    .join("registry")
                    .join("antigravity-acp")
            })
        }
    }
}

pub(super) fn find_opencode_in_paths(paths: &[PathBuf]) -> Option<PathBuf> {
    let name = opencode_binary_name();
    paths
        .iter()
        .map(|p| p.join(name))
        .find(|p| p.is_file())
        .map(|p| {
            if p.is_absolute() {
                p
            } else {
                std::env::current_dir().unwrap_or_default().join(p)
            }
        })
}

impl Launcher {
    pub fn at(executable: PathBuf) -> Self {
        let mut paths = Vec::new();
        if let Some(parent) = executable.parent().filter(|p| !p.as_os_str().is_empty()) {
            paths.push(parent.to_path_buf());
        }
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        Self {
            executable,
            arguments: Vec::new(),
            path: std::env::join_paths(paths).unwrap_or_default(),
        }
    }

    pub(super) async fn find_opencode() -> Option<PathBuf> {
        let mut search_dirs = Vec::new();
        if let Some(home) = home_dir() {
            search_dirs.push(home.join(".opencode").join("bin"));
            search_dirs.push(home.join(".local").join("bin"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            search_dirs.extend(std::env::split_paths(&path));
        }
        #[cfg(target_os = "macos")]
        {
            search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
            search_dirs.push(PathBuf::from("/usr/local/bin"));
        }

        if let Some(binary) = find_opencode_in_paths(&search_dirs) {
            return Some(binary);
        }

        #[cfg(target_os = "macos")]
        {
            let output = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                tokio::process::Command::new("/bin/zsh")
                    .args(["-ilc", "command -v opencode"])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await;
            if let Ok(Ok(output)) = output
                && output.status.success()
            {
                for line in String::from_utf8_lossy(&output.stdout).lines().rev() {
                    let path = PathBuf::from(line.trim());
                    if path.is_absolute()
                        && path.file_name().is_some_and(|n| n == "opencode")
                        && path.is_file()
                    {
                        return Some(path);
                    }
                }
            }
        }
        None
    }

    pub(super) fn find_antigravity() -> Option<PathBuf> {
        let adapter_names: &[&str] = if cfg!(windows) {
            &[
                "agy_acp_server.exe",
                "antigravity-acp.exe",
                "antigravity-acp.cmd",
                "antigravity-acp",
            ]
        } else {
            &["agy_acp_server.par", "antigravity-acp", "agy_acp_server"]
        };

        // 1. crate::headless::config_dir().join("acp-adapters/antigravity") 内
        let config_adapter_dir = crate::headless::config_dir()
            .join("acp-adapters")
            .join("antigravity");
        if let Some(binary) = find_first_existing(&config_adapter_dir, adapter_names) {
            return Some(binary);
        }

        // 2. HOME / USERPROFILE 配下の .gemini/antigravity-acp 内
        if let Some(home) = home_dir() {
            let gemini_dir = home.join(".gemini").join("antigravity-acp");
            if let Some(binary) = find_first_existing(&gemini_dir, adapter_names) {
                return Some(binary);
            }
        }

        // 3. Zed の ACP レジストリキャッシュディレクトリ
        if let Some(zed_dir) = zed_registry_dir()
            && let Some(binary) = find_in_zed_registry(&zed_dir)
        {
            return Some(binary);
        }

        // 4. PATH / ~/.local/bin 上の agy_acp_server.par / agy_acp_server
        let path_names: &[&str] = if cfg!(windows) {
            &[
                "agy_acp_server.exe",
                "agy_acp_server",
                "antigravity-acp.exe",
                "antigravity-acp",
            ]
        } else {
            &["agy_acp_server.par", "agy_acp_server", "antigravity-acp"]
        };
        let mut search_dirs = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default();
        if let Some(home) = home_dir() {
            search_dirs.push(home.join(".local").join("bin"));
        }
        for dir in search_dirs {
            if let Some(binary) = find_first_existing(&dir, path_names) {
                return Some(binary);
            }
        }

        None
    }

    async fn resolve_npx_for(agent: super::Agent) -> Result<Self, String> {
        let mut launcher = Self::resolve().await?;
        launcher.arguments.push("--yes".into());
        launcher.arguments.push(agent.package().into());
        launcher
            .arguments
            .extend(agent.package_args().iter().map(OsString::from));
        Ok(launcher)
    }

    pub async fn resolve_for(agent: super::Agent) -> Result<Self, String> {
        match agent {
            super::Agent::Codex | super::Agent::Claude => Self::resolve_npx_for(agent).await,
            super::Agent::OpenCode => {
                if let Some(binary) = Self::find_opencode().await {
                    let mut launcher = Self::at(binary);
                    launcher.arguments.push("acp".into());
                    Ok(launcher)
                } else {
                    Self::resolve_npx_for(agent).await
                }
            }
            super::Agent::Antigravity => {
                if let Some(binary) = Self::find_antigravity() {
                    let mut launcher = Self::at(binary.clone());
                    if cfg!(target_os = "linux")
                        && binary
                            .file_name()
                            .is_some_and(|name| name == "agy_acp_server.par")
                    {
                        launcher.arguments.push("--uid=".into());
                    }
                    Ok(launcher)
                } else {
                    Self::resolve_npx_for(agent).await
                }
            }
        }
    }

    pub async fn resolve() -> Result<Self, String> {
        let name = if cfg!(windows) { "npx.cmd" } else { "npx" };
        let paths = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        let paths = paths
            .into_iter()
            .chain([
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ])
            .collect::<Vec<_>>();
        if let Some(executable) = paths
            .iter()
            .map(|path| path.join(name))
            .find(|path| path.is_absolute() && path.is_file())
        {
            #[cfg(windows)]
            return Self::windows_npm(executable, &paths);
            #[cfg(not(windows))]
            return Ok(Self::at(executable));
        }
        // Finder does not inherit a user's nvm/mise shell setup. Run only this fixed lookup,
        // never any model/user text, and retain only the absolute executable path.
        #[cfg(target_os = "macos")]
        {
            let output = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                tokio::process::Command::new("/bin/zsh")
                    .args(["-ilc", "command -v npx"])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output(),
            )
            .await;
            if let Ok(Ok(output)) = output
                && output.status.success()
            {
                for line in String::from_utf8_lossy(&output.stdout).lines().rev() {
                    let path = PathBuf::from(line.trim());
                    if path.is_absolute()
                        && path.file_name().is_some_and(|n| n == "npx")
                        && path.is_file()
                    {
                        return Ok(Self::at(path));
                    }
                }
            }
        }
        Err("Node.js/npm was not found. Install Node.js and restart Float DAW.".into())
    }

    #[cfg(any(windows, test))]
    fn windows_npm(npx: PathBuf, paths: &[PathBuf]) -> Result<Self, String> {
        let directory = npx.parent().ok_or("Invalid npm location")?;
        let node = std::iter::once(directory.to_path_buf())
            .chain(paths.iter().cloned())
            .map(|path| path.join("node.exe"))
            .find(|path| path.is_absolute() && path.is_file())
            .ok_or("Node.js was not found beside npm or on the application PATH")?;
        let script = [Some(directory), node.parent()]
            .into_iter()
            .flatten()
            .map(|path| path.join("node_modules/npm/bin/npx-cli.js"))
            .find(|path| path.is_file())
            .ok_or(
                "npm's npx-cli.js was not found. Reinstall Node.js/npm and restart Float DAW.",
            )?;
        // ConPTY uses CreateProcessW and cannot execute npx.cmd. Invoke Node
        // directly in both transports; paths and auth arguments stay separate
        // argv entries, including spaces and shell metacharacters.
        let mut launcher = Self::at(node);
        launcher.arguments.push(script.into_os_string());
        Ok(launcher)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_npm_uses_node_and_a_single_script_argument_in_paths_with_spaces() {
        let root = tempfile::tempdir().unwrap();
        let npm = root.path().join("npm & tools");
        let node = root.path().join("Node JS");
        std::fs::create_dir_all(npm.join("node_modules/npm/bin")).unwrap();
        std::fs::create_dir_all(&node).unwrap();
        std::fs::write(node.join("node.exe"), []).unwrap();
        let script = npm.join("node_modules/npm/bin/npx-cli.js");
        std::fs::write(&script, []).unwrap();
        let launcher =
            Launcher::windows_npm(npm.join("npx.cmd"), std::slice::from_ref(&node)).unwrap();
        assert_eq!(launcher.executable, node.join("node.exe"));
        assert_eq!(launcher.arguments, vec![script.into_os_string()]);
    }

    #[test]
    fn windows_npm_requires_both_node_and_the_cli_script() {
        let root = tempfile::tempdir().unwrap();
        assert!(Launcher::windows_npm(root.path().join("npx.cmd"), &[]).is_err());
        std::fs::write(root.path().join("node.exe"), []).unwrap();
        assert!(Launcher::windows_npm(root.path().join("npx.cmd"), &[]).is_err());
        std::fs::create_dir_all(root.path().join("node_modules/npm/bin")).unwrap();
        std::fs::write(root.path().join("node_modules/npm/bin/npx-cli.js"), []).unwrap();
        assert!(Launcher::windows_npm(root.path().join("npx.cmd"), &[]).is_ok());
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires Node.js/npm and Windows ConPTY"]
    async fn windows_npm_can_start_in_a_login_terminal() {
        use std::io::{Read, Write};
        let launcher = Launcher::resolve().await.unwrap();
        eprintln!("Resolved the npm entry point");
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        eprintln!("Opened the login pseudoterminal");
        let mut command = portable_pty::CommandBuilder::new(&launcher.executable);
        command.env("PATH", &launcher.path);
        command.args(&launcher.arguments);
        command.arg("--version");
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let reading = std::thread::spawn(move || {
            let mut output = Vec::new();
            let mut bytes = [0_u8; 4096];
            let mut queries = super::super::login::CursorQueries::default();
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                for _ in 0..queries.feed(&bytes[..n]) {
                    writer.write_all(b"\x1b[1;1R").unwrap();
                    writer.flush().unwrap();
                }
                output.extend_from_slice(&bytes[..n]);
            }
            output
        });
        let child = pair.slave.spawn_command(command);
        drop(pair.slave);
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                drop(pair.master);
                let _ = reading.join();
                panic!("Cannot start npm in the login terminal: {error}");
            }
        };
        eprintln!("Started npm in the login pseudoterminal");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                panic!("npm did not exit from its login terminal");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        drop(pair.master);
        eprintln!("Closed the login pseudoterminal");
        assert!(status.success());
        assert!(reading.join().unwrap().iter().any(u8::is_ascii_digit));
    }

    #[test]
    fn the_agent_and_login_share_the_node_directory_without_changing_global_path() {
        let before = std::env::var_os("PATH");
        let launcher = Launcher::at(PathBuf::from("/test/node/bin/npx"));
        assert_eq!(
            std::env::split_paths(&launcher.path).next(),
            Some(PathBuf::from("/test/node/bin"))
        );
        assert_eq!(std::env::var_os("PATH"), before);
    }

    #[test]
    fn local_opencode_is_found_and_adds_acp_argument() {
        let root = tempfile::tempdir().unwrap();
        let bin_dir = root.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let binary_name = opencode_binary_name();
        let binary_path = bin_dir.join(binary_name);
        std::fs::write(&binary_path, []).unwrap();

        let found = find_opencode_in_paths(&[bin_dir]);
        assert_eq!(found, Some(binary_path.clone()));

        let mut launcher = Launcher::at(binary_path);
        launcher.arguments.push("acp".into());
        assert_eq!(launcher.arguments, vec![OsString::from("acp")]);
    }

    #[test]
    fn zed_registry_selects_latest_directory_with_binary() {
        let root = tempfile::tempdir().unwrap();
        let v1 = root.path().join("0.1.0");
        let v2 = root.path().join("0.2.0");
        let v3 = root.path().join("0.3.0");
        std::fs::create_dir_all(&v1).unwrap();
        std::fs::create_dir_all(&v2).unwrap();
        std::fs::create_dir_all(&v3).unwrap();

        let target_name = if cfg!(windows) {
            "agy_acp_server.exe"
        } else {
            "agy_acp_server.par"
        };
        std::fs::write(v1.join(target_name), []).unwrap();
        let expected = v2.join(target_name);
        std::fs::write(&expected, []).unwrap();

        let found = find_in_zed_registry(root.path());
        assert_eq!(found, Some(expected));
    }

    #[test]
    fn local_antigravity_linux_uid_flag() {
        let binary = PathBuf::from("/test/bin/agy_acp_server.par");
        let mut launcher = Launcher::at(binary.clone());
        if cfg!(target_os = "linux")
            && binary
                .file_name()
                .is_some_and(|name| name == "agy_acp_server.par")
        {
            launcher.arguments.push("--uid=".into());
        }
        if cfg!(target_os = "linux") {
            assert_eq!(launcher.arguments, vec![OsString::from("--uid=")]);
        } else {
            assert!(launcher.arguments.is_empty());
        }
    }
}
