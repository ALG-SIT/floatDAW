//! Resolve npm for GUI launches, without changing the application's environment.
use std::{ffi::OsString, path::PathBuf};

#[derive(Clone)]
pub(super) struct Launcher {
    pub executable: PathBuf,
    pub path: OsString,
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
            path: std::env::join_paths(paths).unwrap_or_default(),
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
            .into_iter()
            .map(|path| path.join(name))
            .find(|path| path.is_absolute() && path.is_file())
        {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires Node.js/npm and Windows ConPTY"]
    async fn windows_npm_can_start_in_a_login_terminal() {
        use std::io::Read;
        let launcher = Launcher::resolve().await.unwrap();
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        let mut command = portable_pty::CommandBuilder::new(&launcher.executable);
        command.env("PATH", &launcher.path);
        command.arg("--version");
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let reading = std::thread::spawn(move || {
            let mut output = Vec::new();
            let _ = reader.read_to_end(&mut output);
            output
        });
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
}
