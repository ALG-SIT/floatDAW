//! Launch argument parsing shared by the Tauri shell and the headless entry point.
//!
//! Parsing is pure so the exact dialog-free guarantees of `--non-interactive` and
//! `--headless` can be unit tested without a window.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::boot::{BackupPolicy, UncleanShutdownPolicy};

/// Environment variable equivalent to `--non-interactive`.
pub const NON_INTERACTIVE_ENV: &str = "FLOAT_NON_INTERACTIVE";

/// Parsed command line of `float-desktop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchArgs {
    /// Run as an MCP stdio server instead of an editor.
    pub mcp_stdio: bool,
    /// Explicit project directory.
    pub project: Option<PathBuf>,
    /// Create a new project instead of opening `project`.
    pub new_project: bool,
    /// Do not open an audio device (null backend, real-time paced).
    pub no_audio: bool,
    /// Never show any dialog; resolve startup questions by policy.
    pub non_interactive: bool,
    /// Do not create a window or initialize Tauri at all. Implies `non_interactive`.
    pub headless: bool,
    /// Autosave policy after an unclean shutdown.
    pub on_unclean: UncleanShutdownPolicy,
    /// Validated-backup policy.
    pub on_backup: BackupPolicy,
    /// Where the automation RPC socket and discovery file go (default: `<project>/.floatdaw`).
    pub automation_dir: Option<PathBuf>,
    /// Loopback HTTP port for the automation IPC shim (`0` = ephemeral, `None` = disabled).
    pub automation_http_port: Option<u16>,
    /// Enable the automation RPC server in the GUI shell (always on when headless).
    pub automation: bool,
}

impl Default for LaunchArgs {
    fn default() -> Self {
        Self {
            mcp_stdio: false,
            project: None,
            new_project: false,
            no_audio: false,
            non_interactive: false,
            headless: false,
            on_unclean: UncleanShutdownPolicy::Discard,
            on_backup: BackupPolicy::Abort,
            automation_dir: None,
            automation_http_port: None,
            automation: false,
        }
    }
}

/// Argument errors that must abort the process before any window exists.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LaunchArgsError {
    /// `--permission` is reserved for internal trusted paths.
    #[error("--permission is rejected for external stdio entry points")]
    PermissionRejected,
    /// A flag that requires a value was given without one.
    #[error("{0} requires a value")]
    MissingValue(String),
    /// A flag value was not one of the accepted choices.
    #[error("invalid value {value:?} for {flag}; expected one of {expected}")]
    InvalidValue {
        /// Flag name.
        flag: String,
        /// Offending value.
        value: String,
        /// Accepted values.
        expected: &'static str,
    },
    /// `--non-interactive` / `--headless` without `--project`: nothing to open, and asking is
    /// exactly what those flags forbid.
    #[error("--project PATH is required with --non-interactive or --headless")]
    ProjectRequired,
    /// `--mcp-stdio` without `--project`.
    #[error("--project PATH is required when running with --mcp-stdio")]
    McpProjectRequired,
}

/// Whether `path` names a Float DAW project document. File associations on every supported OS
/// match the extension case-insensitively, so `Song.FLOATPROJ` also reaches the app.
pub fn is_project_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("floatproj"))
}

impl LaunchArgs {
    /// Parses the process arguments (without the program name) plus the environment.
    ///
    /// Paths are kept as given: a document name need not be valid UTF-8.
    pub fn parse<I>(args: I, env_non_interactive: bool) -> Result<Self, LaunchArgsError>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let mut result = Self {
            non_interactive: env_non_interactive,
            ..Self::default()
        };
        let mut args = args.into_iter().map(Into::into);
        while let Some(arg) = args.next() {
            let mut value = |flag: &str| {
                args.next()
                    .ok_or_else(|| LaunchArgsError::MissingValue(flag.to_owned()))
            };
            // An argument that is not valid UTF-8 cannot be a flag, only a document path.
            match arg.to_str().unwrap_or_default() {
                "--mcp-stdio" => result.mcp_stdio = true,
                "--project" => result.project = Some(PathBuf::from(value("--project")?)),
                "--new-project" => result.new_project = true,
                "--no-audio" => result.no_audio = true,
                "--non-interactive" => result.non_interactive = true,
                "--headless" => {
                    result.headless = true;
                    result.non_interactive = true;
                    result.automation = true;
                }
                "--automation" => result.automation = true,
                "--automation-dir" => {
                    result.automation_dir = Some(PathBuf::from(value("--automation-dir")?));
                }
                "--automation-http-port" => {
                    let raw = value("--automation-http-port")?
                        .to_string_lossy()
                        .into_owned();
                    result.automation_http_port =
                        Some(raw.parse().map_err(|_| LaunchArgsError::InvalidValue {
                            flag: "--automation-http-port".to_owned(),
                            value: raw,
                            expected: "0-65535",
                        })?);
                }
                "--on-unclean" => {
                    let raw = value("--on-unclean")?.to_string_lossy().into_owned();
                    result.on_unclean = match raw.as_str() {
                        "recover" => UncleanShutdownPolicy::Recover,
                        "discard" => UncleanShutdownPolicy::Discard,
                        _ => {
                            return Err(LaunchArgsError::InvalidValue {
                                flag: "--on-unclean".to_owned(),
                                value: raw,
                                expected: "recover, discard",
                            });
                        }
                    };
                }
                "--on-backup" => {
                    let raw = value("--on-backup")?.to_string_lossy().into_owned();
                    result.on_backup = match raw.as_str() {
                        "accept" => BackupPolicy::Accept,
                        "abort" => BackupPolicy::Abort,
                        _ => {
                            return Err(LaunchArgsError::InvalidValue {
                                flag: "--on-backup".to_owned(),
                                value: raw,
                                expected: "accept, abort",
                            });
                        }
                    };
                }
                "--permission" => return Err(LaunchArgsError::PermissionRejected),
                // Windows/Linux file associations launch the app with the document path.
                _ if result.project.is_none()
                    && !arg.as_encoded_bytes().starts_with(b"-")
                    && is_project_document(Path::new(&arg)) =>
                {
                    result.project = Some(PathBuf::from(arg));
                }
                // Unknown arguments are ignored for compatibility with OS launch arguments
                // (e.g. `-psn_...` on macOS).
                _ => {}
            }
        }
        if result.mcp_stdio && result.project.is_none() {
            return Err(LaunchArgsError::McpProjectRequired);
        }
        if result.non_interactive && result.project.is_none() && !result.mcp_stdio {
            return Err(LaunchArgsError::ProjectRequired);
        }
        Ok(result)
    }

    /// Parses `std::env::args_os()` and `FLOAT_NON_INTERACTIVE`.
    pub fn from_process() -> Result<Self, LaunchArgsError> {
        let env = std::env::var(NON_INTERACTIVE_ENV).is_ok_and(|v| v == "1" || v == "true");
        Self::parse(std::env::args_os().skip(1), env)
    }

    /// Whether any native dialog may be shown during startup.
    pub const fn dialogs_allowed(&self) -> bool {
        !self.non_interactive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<LaunchArgs, LaunchArgsError> {
        LaunchArgs::parse(args.iter().map(|s| (*s).to_owned()), false)
    }

    #[test]
    fn headless_implies_non_interactive_and_automation() {
        let args = parse(&["--headless", "--project", "/tmp/p.floatproj", "--no-audio"]).unwrap();
        assert!(args.headless && args.non_interactive && args.automation && args.no_audio);
        assert!(!args.dialogs_allowed());
        assert_eq!(args.project, Some(PathBuf::from("/tmp/p.floatproj")));
    }

    #[test]
    fn file_association_document_argument_selects_the_project() {
        let args = parse(&[r"C:\Music\Song.floatproj"]).unwrap();
        assert_eq!(
            args.project,
            Some(PathBuf::from(r"C:\Music\Song.floatproj"))
        );
        assert!(!args.new_project);

        let explicit = parse(&["--project", "/a.floatproj", "/b.floatproj"]).unwrap();
        assert_eq!(explicit.project, Some(PathBuf::from("/a.floatproj")));
        assert_eq!(parse(&["notes.txt"]).unwrap().project, None);
    }

    #[test]
    fn document_extension_ignores_case() {
        for name in ["Song.FLOATPROJ", "/tmp/Song.FloatProj"] {
            assert_eq!(parse(&[name]).unwrap().project, Some(PathBuf::from(name)));
        }
        assert_eq!(parse(&["Song.floatproj.bak"]).unwrap().project, None);
        assert_eq!(parse(&["-x.FLOATPROJ"]).unwrap().project, None);
    }

    #[cfg(unix)]
    #[test]
    fn arguments_that_are_not_utf8_are_accepted() {
        use std::os::unix::ffi::OsStringExt;
        let document = OsString::from_vec(b"/tmp/\xff\xfe.floatproj".to_vec());
        let other = OsString::from_vec(b"\xff.txt".to_vec());
        let parse = |args: Vec<OsString>| LaunchArgs::parse(args, false).unwrap();

        // An unrelated argument is ignored, and the document keeps its exact bytes.
        let opened = parse(vec![other, document.clone()]);
        assert_eq!(opened.project, Some(PathBuf::from(&document)));
        let explicit = parse(vec!["--project".into(), document.clone()]);
        assert_eq!(explicit.project, Some(PathBuf::from(&document)));
    }

    #[test]
    fn non_interactive_requires_project() {
        assert_eq!(
            parse(&["--non-interactive"]),
            Err(LaunchArgsError::ProjectRequired)
        );
        assert_eq!(
            parse(&["--headless"]),
            Err(LaunchArgsError::ProjectRequired)
        );
        assert_eq!(
            LaunchArgs::parse(std::iter::empty::<OsString>(), true),
            Err(LaunchArgsError::ProjectRequired)
        );
    }

    #[test]
    fn policies_parse_and_reject_unknown_values() {
        let args = parse(&[
            "--non-interactive",
            "--project",
            "p",
            "--on-unclean",
            "recover",
            "--on-backup",
            "accept",
            "--automation-http-port",
            "0",
        ])
        .unwrap();
        assert_eq!(args.on_unclean, UncleanShutdownPolicy::Recover);
        assert_eq!(args.on_backup, BackupPolicy::Accept);
        assert_eq!(args.automation_http_port, Some(0));
        assert!(matches!(
            parse(&["--project", "p", "--on-unclean", "maybe"]),
            Err(LaunchArgsError::InvalidValue { .. })
        ));
        assert_eq!(
            parse(&["--project", "p", "--on-backup"]),
            Err(LaunchArgsError::MissingValue("--on-backup".to_owned()))
        );
    }

    #[test]
    fn interactive_launch_without_project_is_allowed_and_permission_is_rejected() {
        let args = parse(&[]).unwrap();
        assert!(args.dialogs_allowed());
        assert_eq!(args.project, None);
        assert_eq!(
            parse(&["--permission", "x"]),
            Err(LaunchArgsError::PermissionRejected)
        );
        assert_eq!(
            parse(&["--mcp-stdio"]),
            Err(LaunchArgsError::McpProjectRequired)
        );
    }
}
