use nix::sys::wait::{WaitStatus, waitpid};
use nix::unistd::Pid;
use std::ffi::OsString;

pub(super) const FLAG: &str = "--float-private-handoff-supervisor";

pub(super) fn run_if_requested(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
    run_with_policy(args, hide_own_dock_identity)
}

fn run_with_policy(
    args: impl IntoIterator<Item = OsString>,
    hide: impl FnOnce() -> bool,
) -> Option<i32> {
    let mut args = args.into_iter();
    args.next();
    if args.next().as_deref() != Some(std::ffi::OsStr::new(FLAG)) {
        return None;
    }
    let pid = args
        .next()
        .and_then(|s| s.into_string().ok())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|p| *p > 0);
    if args.next().is_some() || pid.is_none() {
        eprintln!("Invalid private handoff supervisor arguments");
        return Some(2);
    }
    // Policy refusal is nonfatal: Vite must outlive the successor, not the UI.
    let _ = hide();
    Some(wait_for_child(Pid::from_raw(pid.unwrap())))
}

/// Only the cleaned-up development supervisor may surrender its own GUI identity.
/// Refusal (including a non-main-thread caller) must never end the child wait:
/// the original process lifetime is also the development Vite server's lifetime.
fn hide_own_dock_identity() -> bool {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("Could not hide project handoff supervisor: not on main thread");
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    let accepted = app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    if !accepted {
        eprintln!("Could not hide project handoff supervisor: activation policy refused");
    }
    accepted
}

fn wait_for_child(pid: Pid) -> i32 {
    loop {
        match waitpid(pid, None) {
            Ok(WaitStatus::Exited(_, code)) => return code,
            Ok(WaitStatus::Signaled(_, signal, _)) => return 128 + signal as i32,
            Err(nix::errno::Errno::EINTR) => continue,
            Err(error) => {
                eprintln!("Could not wait for project handoff child: {error}");
                return 1;
            }
            Ok(_) => continue,
        }
    }
}

/// Called only for an owned development successor, after Tauri has torn down.
/// On either lookup or exec failure, hide this original process before its caller
/// resumes the existing Child::wait path. Never touch the successor's policy.
pub(super) fn exec_or_hide(exe: std::io::Result<std::path::PathBuf>, child_id: u32) {
    match exe {
        Ok(exe) => {
            let error = exec(&exe, child_id);
            eprintln!(
                "Could not exec project handoff supervisor: {error}; falling back to child wait"
            );
        }
        Err(error) => eprintln!(
            "Could not locate project handoff supervisor: {error}; falling back to child wait"
        ),
    }
    hide_own_dock_identity();
}

/// Replace the caller with the real desktop supervisor, retaining its PID and child.
pub(super) fn exec(exe: &std::path::Path, child_id: u32) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(exe)
        .arg(FLAG)
        .arg(child_id.to_string())
        .exec()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_arguments_are_strict_and_nonchildren_rejected() {
        let run = |args: &[&str]| run_if_requested(args.iter().map(OsString::from));
        assert_eq!(run(&["app", "--normal"]), None);
        for args in [
            &["app", FLAG][..],
            &["app", FLAG, "0"],
            &["app", FLAG, "-1"],
            &["app", FLAG, "1", "extra"],
            &["app", FLAG, "1x"],
        ] {
            assert_eq!(run(args), Some(2));
        }
        assert_eq!(run(&["app", FLAG, "1"]), Some(1));
    }
    #[test]
    fn normal_and_invalid_entries_do_not_change_policy() {
        for (args, expected) in [
            (vec!["app", "--normal"], None),
            (vec!["app", FLAG, "0"], Some(2)),
            (vec!["app", FLAG, "1", "extra"], Some(2)),
        ] {
            assert_eq!(
                run_with_policy(args.into_iter().map(OsString::from), || {
                    panic!("policy must not change before private argument validation")
                }),
                expected
            );
        }
    }

    #[test]
    fn policy_refusal_still_waits_and_returns_child_exit() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 0.1; exit 37"])
            .spawn()
            .unwrap();
        let mut called = false;
        let status = run_with_policy(
            ["app".into(), FLAG.into(), child.id().to_string().into()],
            || {
                called = true;
                false
            },
        );
        assert!(called);
        assert_eq!(status, Some(37));
        assert!(child.wait().is_err(), "supervisor must reap the child");
    }

    #[test]
    fn waits_for_owned_child_and_returns_real_exit() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 37"])
            .spawn()
            .unwrap();
        assert_eq!(wait_for_child(Pid::from_raw(child.id() as i32)), 37);
        assert!(child.wait().is_err());
    }
}
