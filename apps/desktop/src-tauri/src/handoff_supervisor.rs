use nix::sys::wait::{WaitStatus, waitpid};
use nix::unistd::Pid;
use std::ffi::OsString;

pub(super) const FLAG: &str = "--float-private-handoff-supervisor";

pub(super) fn run_if_requested(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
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
    Some(wait_for_child(Pid::from_raw(pid.unwrap())))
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
    fn waits_for_owned_child_and_returns_real_exit() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 37"])
            .spawn()
            .unwrap();
        assert_eq!(wait_for_child(Pid::from_raw(child.id() as i32)), 37);
        assert!(child.wait().is_err());
    }
}
