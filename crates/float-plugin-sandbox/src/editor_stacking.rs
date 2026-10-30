//! Policy that keeps child-owned native plug-in editor windows in front of the DAW.
//!
//! A window of the sandbox process cannot be a child or owned window of the DAW main
//! window (different process; an owner relation would also attach input queues, so a
//! hung plug-in could freeze the host UI). Instead the editors are "floating while
//! Float DAW is active", the usual DAW behaviour: they use a floating/topmost level
//! while the DAW (or any sandbox process of the same DAW) is the foreground
//! application, and fall back to the normal level when another application is
//! foreground so they never cover unrelated applications.
//!
//! The decision is a pure function so it is unit-tested on every platform; the
//! platform bridges only feed it process ids and apply the result.

// Only the platform bridges consume most items; Linux has no native editors.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]

#[cfg(any(target_os = "macos", test))]
use std::ffi::c_int;

/// Environment variable that carries the DAW host process id to every sandbox child.
///
/// The spawning (host) process sets it in `sandbox_command`; the child never trusts
/// it beyond comparing process ids, so a wrong value only disables floating.
pub const HOST_PID_ENV: &str = "FLOAT_HOST_PID";

/// Optional foreground owner when a dedicated window uses a separate DAW worker.
pub const OWNER_PID_ENV: &str = "FLOAT_EDITOR_OWNER_PID";

/// Select a validated UI owner, retaining the normal worker PID as the fallback.
pub fn editor_owner_pid(value: Option<&str>, worker_pid: u32) -> u32 {
    parse_host_pid(value).unwrap_or(worker_pid)
}

/// Parses the host pid from the environment value; rejects empty, zero or non-numeric input.
pub fn parse_host_pid(value: Option<&str>) -> Option<u32> {
    value?.trim().parse::<u32>().ok().filter(|pid| *pid != 0)
}

/// Reads and validates `FLOAT_HOST_PID` from this process's environment.
pub fn host_pid_from_env() -> Option<u32> {
    parse_host_pid(std::env::var(HOST_PID_ENV).ok().as_deref())
}

/// Returns true when editor windows should float above ordinary windows.
///
/// `foreground_parent_pid` is the parent of the foreground process when known; it lets
/// sibling sandbox processes of the same DAW (another plug-in's editor) keep this
/// editor floating, so activating one plug-in never sends another plug-in's editor
/// behind the main window. Without a validated host pid nothing floats.
pub fn should_float(
    host_pid: Option<u32>,
    own_pid: u32,
    foreground_pid: u32,
    foreground_parent_pid: Option<u32>,
) -> bool {
    let Some(host) = host_pid else {
        return false;
    };
    foreground_pid != 0
        && (foreground_pid == host
            || foreground_pid == own_pid
            || foreground_parent_pid == Some(host))
}

/// C-ABI form of [`should_float`] handed to the AppKit bridge.
///
/// Non-positive ids mean "unknown". Returns 1 to float, 0 for the normal level.
#[cfg(any(target_os = "macos", test))]
pub extern "C" fn should_float_c(
    host_pid: c_int,
    own_pid: c_int,
    foreground_pid: c_int,
    foreground_parent_pid: c_int,
) -> c_int {
    let positive = |value: c_int| u32::try_from(value).ok().filter(|pid| *pid != 0);
    let (Some(own), Some(foreground)) = (positive(own_pid), positive(foreground_pid)) else {
        return 0;
    };
    c_int::from(should_float(
        positive(host_pid),
        own,
        foreground,
        positive(foreground_parent_pid),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn renderer_owner_pid_requires_a_valid_nonzero_pid() {
        assert_eq!(super::editor_owner_pid(Some("123"), 42), 123);
        for value in [None, Some("0"), Some("invalid"), Some("-1")] {
            assert_eq!(super::editor_owner_pid(value, 42), 42);
        }
    }
    use super::*;

    const HOST: u32 = 100;
    const OWN: u32 = 200;

    #[test]
    fn floats_when_host_or_self_is_foreground() {
        assert!(should_float(Some(HOST), OWN, HOST, None));
        assert!(should_float(Some(HOST), OWN, OWN, None));
    }

    #[test]
    fn floats_for_sibling_sandbox_of_same_host() {
        assert!(should_float(Some(HOST), OWN, 300, Some(HOST)));
    }

    #[test]
    fn does_not_float_over_unrelated_applications() {
        assert!(!should_float(Some(HOST), OWN, 300, None));
        assert!(!should_float(Some(HOST), OWN, 300, Some(999)));
    }

    #[test]
    fn never_floats_without_validated_host_or_foreground() {
        assert!(!should_float(None, OWN, OWN, None));
        assert!(!should_float(Some(HOST), OWN, 0, Some(HOST)));
    }

    #[test]
    fn host_pid_parsing_rejects_invalid_values() {
        assert_eq!(parse_host_pid(Some(" 4242 ")), Some(4242));
        assert_eq!(parse_host_pid(Some("0")), None);
        assert_eq!(parse_host_pid(Some("-1")), None);
        assert_eq!(parse_host_pid(Some("abc")), None);
        assert_eq!(parse_host_pid(Some("")), None);
        assert_eq!(parse_host_pid(None), None);
    }

    #[test]
    fn c_abi_matches_pure_policy_and_rejects_unknown_ids() {
        assert_eq!(should_float_c(100, 200, 100, 0), 1);
        assert_eq!(should_float_c(100, 200, 300, 100), 1);
        assert_eq!(should_float_c(100, 200, 300, 0), 0);
        assert_eq!(should_float_c(0, 200, 200, 0), 0);
        assert_eq!(should_float_c(100, 200, -1, 100), 0);
    }
}
