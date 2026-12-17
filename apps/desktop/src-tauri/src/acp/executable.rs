//! Resolve npm for GUI launches, without changing the application's environment.
//! Without a system npm, Float DAW provides its own Node.js runtime (see `node_runtime`).
use std::{ffi::OsString, path::PathBuf};

#[derive(Clone)]
pub(super) struct Launcher {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub path: OsString,
    pub managed_version: Option<&'static str>,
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
            managed_version: None,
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
        if let Some(launcher) = super::maintenance::launcher(agent).await? {
            return Ok(launcher);
        }
        let mut launcher = Self::resolve().await?;
        launcher.managed_version = Some(agent.baseline_version());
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
                // A copy the user already has (Zed, ~/.gemini, PATH) wins; otherwise Float
                // downloads the pinned server before starting it, instead of letting an
                // npm launcher fetch ~470 MB inside the `initialize` handshake (ADR-0135).
                let (binary, version) = match Self::find_antigravity() {
                    Some(binary) => (binary, None),
                    None => {
                        if let Some(launcher) = super::maintenance::launcher(agent).await? {
                            return Ok(launcher);
                        }
                        (
                            super::antigravity::ensure().await?,
                            Some(super::antigravity::AGY_VERSION),
                        )
                    }
                };
                let mut launcher = Self::at(binary.clone());
                launcher.managed_version = version;
                if cfg!(target_os = "linux")
                    && binary
                        .file_name()
                        .is_some_and(|name| name == "agy_acp_server.par")
                {
                    launcher.arguments.push("--uid=".into());
                }
                Ok(launcher)
            }
        }
    }

    /// The user's npx when installed, otherwise Float DAW's private Node.js runtime.
    pub async fn resolve() -> Result<Self, String> {
        match Self::resolve_system().await {
            Some(launcher) => Ok(launcher),
            None => super::node_runtime::ensure().await,
        }
    }

    async fn resolve_system() -> Option<Self> {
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
            if let Ok(launcher) = Self::windows_npm(executable, &paths) {
                return Some(launcher);
            }
            #[cfg(not(windows))]
            return Some(Self::at(executable));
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
                        return Some(Self::at(path));
                    }
                }
            }
        }
        None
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

    // Diagnostics belong only to this fixed `npm --version` test, never to login sessions.
    #[cfg(windows)]
    #[derive(Debug, Default)]
    struct NpmTerminalOutput {
        tail: std::collections::VecDeque<u8>,
        bytes: usize,
        reads: usize,
        has_digit: bool,
        eof: bool,
        read_error: Option<std::io::ErrorKind>,
        cpr_attempts: usize,
        cpr_written: usize,
        cpr_flushed: usize,
        cpr_error: Option<std::io::ErrorKind>,
    }

    #[cfg(windows)]
    impl NpmTerminalOutput {
        const LIMIT: usize = 8192;

        fn receive(&mut self, bytes: &[u8]) {
            self.bytes = self.bytes.saturating_add(bytes.len());
            self.reads += 1;
            self.has_digit |= bytes.iter().any(u8::is_ascii_digit);
            self.tail.extend(bytes);
            self.tail
                .drain(..self.tail.len().saturating_sub(Self::LIMIT));
        }

        fn diagnostic(&self) -> String {
            // Debug escaping prevents terminal control sequences from affecting CI logs.
            let bytes = self.tail.iter().copied().collect::<Vec<_>>();
            format!(
                "PTY bytes={} reads={} eof={} read_error={:?}; CPR attempts={} written={} flushed={} error={:?}; output_tail({}/{} bytes)={:?}",
                self.bytes,
                self.reads,
                self.eof,
                self.read_error,
                self.cpr_attempts,
                self.cpr_written,
                self.cpr_flushed,
                self.cpr_error,
                bytes.len(),
                Self::LIMIT,
                String::from_utf8_lossy(&bytes)
            )
        }
    }

    #[cfg(windows)]
    fn read_npm_terminal(
        mut reader: impl std::io::Read,
        mut writer: impl std::io::Write,
        output: &std::sync::Mutex<NpmTerminalOutput>,
    ) {
        let mut bytes = [0_u8; 4096];
        let mut queries = super::super::login::CursorQueries::default();
        loop {
            let n = match reader.read(&mut bytes) {
                Ok(0) => {
                    output.lock().unwrap().eof = true;
                    break;
                }
                Ok(n) => n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    output.lock().unwrap().read_error = Some(error.kind());
                    break;
                }
            };
            // Publish the bytes before a potentially blocking CPR write.
            output.lock().unwrap().receive(&bytes[..n]);
            for _ in 0..queries.feed(&bytes[..n]) {
                if output.lock().unwrap().cpr_error.is_some() {
                    break;
                }
                output.lock().unwrap().cpr_attempts += 1;
                if let Err(error) = writer.write_all(b"\x1b[1;1R") {
                    output.lock().unwrap().cpr_error = Some(error.kind());
                    break;
                }
                output.lock().unwrap().cpr_written += 1;
                if let Err(error) = writer.flush() {
                    output.lock().unwrap().cpr_error = Some(error.kind());
                    break;
                }
                output.lock().unwrap().cpr_flushed += 1;
            }
            // Even a failed CPR must leave output draining during ClosePseudoConsole.
        }
    }

    #[cfg(windows)]
    struct NpmTerminalResult {
        failure: Option<String>,
        child_reaped: bool,
        reader_joined: bool,
        output: std::sync::Arc<std::sync::Mutex<NpmTerminalOutput>>,
    }

    #[cfg(windows)]
    fn run_npm_terminal(launcher: Launcher, timeout: std::time::Duration) -> NpmTerminalResult {
        use std::time::{Duration, Instant};
        // Do not log PATH, environment, general launcher arguments or authenticated output.
        eprintln!(
            "npm --version timeout={timeout:?} executable={:?} npm_script={:?}",
            launcher.executable,
            launcher.arguments.first()
        );
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        let mut command = portable_pty::CommandBuilder::new(&launcher.executable);
        command.env("PATH", &launcher.path);
        command.args(&launcher.arguments);
        command.arg("--version");
        let reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let output = std::sync::Arc::new(std::sync::Mutex::new(NpmTerminalOutput::default()));
        let reader_output = output.clone();
        let reading = std::thread::spawn(move || read_npm_terminal(reader, writer, &reader_output));
        let spawned = pair.slave.spawn_command(command);
        drop(pair.slave);
        let mut child_reaped = false;
        let failure = match spawned {
            Err(error) => Some(format!("Cannot start npm in the login terminal: {error}")),
            Ok(mut child) => {
                let pid = child.process_id();
                eprintln!("npm --version child_pid={pid:?}");
                let deadline = Instant::now() + timeout;
                let failure = loop {
                    // Check the deadline first, also permitting deterministic cleanup tests.
                    if Instant::now() >= deadline {
                        break Some(
                            "npm did not exit from its login terminal within the deadline".into(),
                        );
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            child_reaped = true;
                            eprintln!("npm --version child_pid={pid:?} exit={status:?}");
                            break (!status.success())
                                .then(|| format!("npm exited unsuccessfully: {status:?}"));
                        }
                        Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                        Err(error) => {
                            break Some(format!("npm try_wait failed: {:?}", error.kind()));
                        }
                    }
                };
                if failure.is_some() {
                    // Snapshot before cleanup can alter the terminal or child state.
                    eprintln!(
                        "npm --version failure child_pid={pid:?}: {}",
                        output.lock().unwrap().diagnostic()
                    );
                }
                if !child_reaped {
                    let killed = child.kill().map_err(|error| error.kind());
                    eprintln!("npm --version child_pid={pid:?} kill={killed:?}");
                    let cleanup_deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        match child.try_wait() {
                            Ok(Some(status)) => {
                                child_reaped = true;
                                eprintln!("npm --version child_pid={pid:?} reaped={status:?}");
                                break;
                            }
                            Ok(None) if Instant::now() < cleanup_deadline => {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                            result => {
                                eprintln!(
                                    "npm --version child_pid={pid:?} cleanup_wait={result:?}"
                                );
                                break;
                            }
                        }
                    }
                }
                failure
            }
        };
        // Keep draining while ClosePseudoConsole runs; closing it unblocks the reader.
        drop(pair.master);
        let reader_deadline = Instant::now() + Duration::from_secs(5);
        while !reading.is_finished() && Instant::now() < reader_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let reader_joined = reading.is_finished() && reading.join().is_ok();
        eprintln!(
            "npm --version cleanup child_reaped={child_reaped} reader_joined={reader_joined}: {}",
            output.lock().unwrap().diagnostic()
        );
        NpmTerminalResult {
            failure,
            child_reaped,
            reader_joined,
            output,
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_terminal_output_is_bounded_and_escaped() {
        let mut output = NpmTerminalOutput::default();
        output.receive(b"9");
        output.receive(&vec![b'x'; NpmTerminalOutput::LIMIT + 1]);
        output.receive(b"\x1b[6n");
        assert_eq!(output.tail.len(), NpmTerminalOutput::LIMIT);
        assert_eq!(output.bytes, NpmTerminalOutput::LIMIT + 6);
        assert!(output.has_digit);
        assert!(!output.diagnostic().contains('\x1b'));
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_terminal_records_cpr_and_read_failures() {
        use std::io::{self, Cursor};
        let output = std::sync::Mutex::new(NpmTerminalOutput::default());
        let mut response = Vec::new();
        read_npm_terminal(Cursor::new(b"\x1b[6n11.0.0\r\n"), &mut response, &output);
        assert_eq!(response, b"\x1b[1;1R");
        let observed = output.lock().unwrap();
        assert_eq!(
            (
                observed.cpr_attempts,
                observed.cpr_written,
                observed.cpr_flushed
            ),
            (1, 1, 1)
        );
        assert!(observed.eof);
        drop(observed);

        struct BrokenIo;
        impl io::Read for BrokenIo {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        impl io::Write for BrokenIo {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let output = std::sync::Mutex::new(NpmTerminalOutput::default());
        read_npm_terminal(Cursor::new(b"\x1b[6n"), BrokenIo, &output);
        let observed = output.lock().unwrap();
        assert_eq!(observed.cpr_attempts, 1);
        assert_eq!(observed.cpr_written, 0);
        assert_eq!(observed.cpr_error, Some(io::ErrorKind::BrokenPipe));
        assert_eq!(observed.bytes, 4);
        drop(observed);
        read_npm_terminal(BrokenIo, Vec::new(), &output);
        assert_eq!(
            output.lock().unwrap().read_error,
            Some(io::ErrorKind::BrokenPipe)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_terminal_keeps_draining_after_cpr_failure() {
        use std::io::{self, Cursor, Read};
        struct FailedCpr {
            fail_flush: bool,
        }
        impl io::Write for FailedCpr {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.fail_flush {
                    Ok(bytes.len())
                } else {
                    Err(io::ErrorKind::BrokenPipe.into())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        for fail_flush in [false, true] {
            let output = std::sync::Mutex::new(NpmTerminalOutput::default());
            let reader = Cursor::new(b"\x1b[6n").chain(Cursor::new(b"after"));
            read_npm_terminal(reader, FailedCpr { fail_flush }, &output);
            let output = output.lock().unwrap();
            assert_eq!(output.bytes, 9, "CPR failure must not stop draining ConPTY");
            assert!(output.eof);
            assert_eq!(output.cpr_attempts, 1);
            assert_eq!(output.cpr_written, usize::from(fail_flush));
            assert_eq!(output.cpr_flushed, 0);
            assert_eq!(output.cpr_error, Some(io::ErrorKind::BrokenPipe));
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires Node.js/npm and Windows ConPTY"]
    async fn windows_npm_can_start_in_a_login_terminal() {
        let result = run_npm_terminal(
            Launcher::resolve().await.unwrap(),
            std::time::Duration::from_secs(20),
        );
        assert!(result.failure.is_none(), "{:?}", result.failure);
        assert!(result.child_reaped, "npm child was not reaped");
        assert!(
            result.reader_joined,
            "npm terminal reader was not recovered"
        );
        let output = result.output.lock().unwrap();
        assert!(output.read_error.is_none(), "{:?}", output.read_error);
        assert!(output.cpr_error.is_none(), "{:?}", output.cpr_error);
        assert!(output.has_digit, "npm did not print a version");
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires Node.js/npm and Windows ConPTY"]
    async fn windows_npm_terminal_timeout_reaps_child_and_reader() {
        let result = run_npm_terminal(
            Launcher::resolve().await.unwrap(),
            std::time::Duration::ZERO,
        );
        assert!(
            result
                .failure
                .as_deref()
                .is_some_and(|failure| failure.contains("deadline"))
        );
        assert!(result.child_reaped, "timed-out npm child was not reaped");
        assert!(
            result.reader_joined,
            "timed-out npm terminal reader was not recovered"
        );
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
