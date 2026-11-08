//! Console policy for ordinary ACP children, never the ConPTY login session.

pub(super) fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: preserve piped I/O without opening a console in the GUI host.
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::hide_console;
    use std::process::{Command, Stdio};

    #[test]
    fn normal_adapter_and_cleanup_apply_console_policy() {
        let source = include_str!("mod.rs");
        assert!(source.contains("process::hide_console(command.as_std_mut());"));
        assert!(source.contains("process::hide_console(&mut command);"));
    }

    #[cfg(unix)]
    #[test]
    fn non_windows_policy_preserves_arguments_and_piped_io() {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "printf acp-pipe"])
            .stdout(Stdio::piped());
        hide_console(&mut command);
        let result = command.output().unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, b"acp-pipe");
    }

    #[cfg(windows)]
    #[test]
    fn windows_child_has_no_console_and_retains_piped_io() {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command",
            "Add-Type -Name Native -Namespace AcpTest -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; [Console]::Write([AcpTest.Native]::GetConsoleWindow().ToInt64())"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        hide_console(&mut command);
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "0");
    }
}
