//! Application engine selection; independent EngineService constructors keep their profiles.

use std::ffi::OsStr;

/// Explicit application startup choice (never a recovery fallback).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplicationEngine {
    /// Normal semantic music-making runtime.
    Music,
    /// Opt-in diagnostic runtime, not Music migration qualification.
    DiagnosticLegacy,
}

/// Resolve the historical opt-in variable at the application boundary.
pub fn resolve_engine(value: Option<&OsStr>) -> Result<ApplicationEngine, &'static str> {
    match value {
        None => Ok(ApplicationEngine::Music),
        Some(value) if value == OsStr::new("1") => Ok(ApplicationEngine::Music),
        Some(value) if value == OsStr::new("0") => Ok(ApplicationEngine::DiagnosticLegacy),
        Some(_) => Err(
            "Invalid FLOAT_MUSIC_MAKING_ENGINE: expected 1 (Music, the default) or 0 (diagnostic Legacy only); no engine was started",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_flag_defaults_to_music() {
        assert_eq!(resolve_engine(None), Ok(ApplicationEngine::Music));
    }

    #[test]
    fn explicit_historical_overrides_are_preserved() {
        assert_eq!(
            resolve_engine(Some(OsStr::new("1"))),
            Ok(ApplicationEngine::Music)
        );
        assert_eq!(
            resolve_engine(Some(OsStr::new("0"))),
            Ok(ApplicationEngine::DiagnosticLegacy)
        );
    }

    #[test]
    fn invalid_flag_fails_instead_of_selecting_legacy() {
        for value in ["", "true", "false", "legacy", "music", " 1", "2"] {
            assert!(
                resolve_engine(Some(OsStr::new(value))).is_err(),
                "{value:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn invalid_unicode_is_not_a_legacy_request() {
        use std::os::unix::ffi::OsStrExt;
        assert!(resolve_engine(Some(OsStr::from_bytes(&[0xff]))).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn invalid_unicode_is_not_a_legacy_request() {
        use std::os::windows::ffi::OsStringExt;
        let value = std::ffi::OsString::from_wide(&[0xd800]);
        assert!(resolve_engine(Some(&value)).is_err());
    }
}
