use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Row {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub stat: String,
    pub start: String,
    pub comm: String,
}
impl Row {
    pub fn live(&self) -> bool {
        !self.stat.starts_with(['Z', 'X'])
    }
}

// Drain both pipes concurrently: a full pipe must not prevent child exit.
pub fn run(mut command: Command) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel();
    for (index, mut pipe) in [
        Box::new(child.stdout.take().ok_or("missing stdout")?) as Box<dyn Read + Send>,
        Box::new(child.stderr.take().ok_or("missing stderr")?),
    ]
    .into_iter()
    .enumerate()
    {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe
                .read_to_end(&mut bytes)
                .map(|_| bytes)
                .map_err(|e| e.to_string());
            let _ = tx.send((index, result));
        });
    }
    drop(tx);
    let deadline = Instant::now() + LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let kill = child.kill();
                let reap_deadline = Instant::now() + LIMIT;
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if Instant::now() < reap_deadline => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        other => {
                            return Err(format!(
                                "command timeout; kill={kill:?}; uncertain reap={other:?}"
                            ));
                        }
                    }
                }
                return Err(format!("command timeout; kill={kill:?}"));
            }
            Err(e) => return Err(format!("command wait failed: {e}")),
        }
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let first = rx
        .recv_timeout(remaining)
        .map_err(|e| format!("pipe drain: {e}"))?;
    let second = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| format!("pipe drain: {e}"))?;
    let (stdout, stderr) = if first.0 == 0 {
        (first.1?, second.1?)
    } else {
        (second.1?, first.1?)
    };
    if !status.success() {
        return Err(format!(
            "command failed {status}: {}",
            String::from_utf8_lossy(&stderr)
        ));
    }
    Ok(stdout)
}

pub fn parse(bytes: &[u8], own_pid: u32) -> Result<Vec<Row>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let mut next = || f.next().ok_or_else(|| format!("malformed ps row: {line}"));
        let pid = next()?.parse().map_err(|_| format!("bad pid: {line}"))?;
        let ppid = next()?.parse().map_err(|_| format!("bad ppid: {line}"))?;
        let pgid = next()?.parse().map_err(|_| format!("bad pgid: {line}"))?;
        let stat = next()?.to_string();
        let mut start = Vec::new();
        for _ in 0..5 {
            start.push(next()?.to_string());
        }
        let comm = f.collect::<Vec<_>>().join(" ");
        if comm.is_empty() {
            return Err(format!("missing command: {line}"));
        }
        rows.push(Row {
            pid,
            ppid,
            pgid,
            stat,
            start: start.join(" "),
            comm,
        });
    }
    if !rows.iter().any(|r| r.pid == own_pid) {
        return Err("ps table missing own process".into());
    }
    Ok(rows)
}
pub fn snapshot() -> Result<Vec<Row>, String> {
    let mut command = Command::new("/bin/ps");
    command
        .args(["-A", "-o", "pid=,ppid=,pgid=,stat=,lstart=,comm="])
        .env("LC_ALL", "C");
    parse(&run(command)?, std::process::id())
}
#[cfg(not(target_os = "macos"))]
pub fn helper_exited(rows: &[Row], identity: &Row) -> Result<bool, String> {
    match rows.iter().find(|r| r.pid == identity.pid) {
        None => Ok(true),
        Some(row)
            if row.pgid != identity.pgid
                || row.start != identity.start
                || row.comm != identity.comm =>
        {
            Err(format!(
                "helper identity changed or escaped: {row:?}; [DEBUG-g7] expected={identity:?}; observed={row:?}; pgid_changed={}; start_changed={}; comm_changed={}",
                row.pgid != identity.pgid,
                row.start != identity.start,
                row.comm != identity.comm
            ))
        }
        Some(row) => Ok(!row.live()),
    }
}

#[derive(Debug)]
pub struct CleanupReport {
    pub no_live_members: bool,
    pub reaped: bool,
    pub signal: Result<(), String>,
}
pub struct Guard {
    parent: Child,
    pgid: u32,
    reaped: bool,
}
impl Guard {
    pub fn spawn(mut cmd: Command) -> Result<Self, String> {
        let parent = cmd
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pgid = parent.id();
        Ok(Self {
            parent,
            pgid,
            reaped: false,
        })
    }
    pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.parent.stdout.take()
    }
    pub fn kill_leader(&mut self) -> std::io::Result<()> {
        self.parent.kill()
    }
    pub fn pgid(&self) -> u32 {
        self.pgid
    }
    pub fn cleanup(&mut self) -> Result<CleanupReport, String> {
        self.cleanup_with_observer(snapshot)
    }
    pub fn is_reaped(&self) -> bool {
        self.reaped
    }
    pub fn cleanup_with_observer(
        &mut self,
        mut observe: impl FnMut() -> Result<Vec<Row>, String>,
    ) -> Result<CleanupReport, String> {
        if self.reaped {
            return Err("leader already reaped; group signals forbidden".into());
        }
        // process_group(0) established this private group at spawn; the held,
        // unreaped Child pins its leader PID. Observation is not a prerequisite.
        let mut kill = Command::new("/bin/kill");
        kill.args(["-KILL", "--", &format!("-{}", self.pgid)]);
        let signal = run(kill).map(|_| ());
        let fallback = if signal.is_err() {
            Some(self.parent.kill().map_err(|e| e.to_string()))
        } else {
            None
        };
        // No group signal after this point: never reap before the final attempt.
        let deadline = Instant::now() + LIMIT;
        let observation = loop {
            match observe() {
                Ok(rows) if !rows.iter().any(|r| r.pgid == self.pgid && r.live()) => break Ok(()),
                Ok(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Ok(_) => break Err(format!("live group remains {}", self.pgid)),
                Err(e) => break Err(format!("group observation failed: {e}")),
            }
        };
        let deadline = Instant::now() + LIMIT;
        let reap = loop {
            match self.parent.try_wait() {
                Ok(Some(_)) => {
                    self.reaped = true;
                    break Ok(());
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                result => break Err(format!("leader reap uncertain: {result:?}")),
            }
        };
        if observation.is_err() || reap.is_err() {
            return Err(format!(
                "cleanup uncertain: observation={observation:?}; signal={signal:?}; fallback={fallback:?}; reap={reap:?}"
            ));
        }
        Ok(CleanupReport {
            no_live_members: true,
            reaped: true,
            signal,
        })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if !self.reaped {
            eprintln!("watchdog drop cleanup: {:?}", self.cleanup());
        }
    }
}

#[cfg(target_os = "macos")]
mod darwin_watch {
    use super::Row;
    use libproc::libproc::{
        bsd_info::BSDInfo,
        proc_pid::{pidinfo, pidpath},
    };
    use nix::libc;
    use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};

    #[derive(Debug, PartialEq, Eq)]
    struct Identity {
        sec: u64,
        usec: u64,
        path: Vec<u8>,
    }

    // A metadata error is never itself proof of exit.
    fn metadata(pid: u32) -> Result<Identity, String> {
        let pid = i32::try_from(pid).map_err(|_| "invalid pid")?;
        let info = pidinfo::<BSDInfo>(pid, 0).map_err(|e| format!("pidinfo: {e}"))?;
        if info.pbi_pid != pid as u32
            || info.pbi_start_tvsec == 0
            || info.pbi_start_tvusec >= 1_000_000
        {
            return Err("malformed process identity".into());
        }
        let path = pidpath(pid).map_err(|e| format!("pidpath: {e}"))?;
        if !path.starts_with('/') || path.as_bytes().contains(&0) {
            return Err("malformed process path".into());
        }
        Ok(Identity {
            sec: info.pbi_start_tvsec,
            usec: info.pbi_start_tvusec,
            path: path.into_bytes(),
        })
    }
    fn membership(row: &Row, original: &Row) -> Result<(), String> {
        if row.pgid != original.pgid
            || row.start != original.start
            || (row.ppid != original.ppid && row.ppid != 1)
        {
            return Err(format!("helper membership changed: {row:?}"));
        }
        Ok(())
    }
    fn identity_matches(current: &Identity, original: &Identity) -> Result<(), String> {
        if current != original {
            Err(format!(
                "helper kernel identity changed: {current:?} != {original:?}"
            ))
        } else {
            Ok(())
        }
    }
    fn event_flags(flags: u32) -> Result<bool, String> {
        if flags & libc::NOTE_EXEC != 0 {
            return Err("helper executed another image".into());
        }
        if flags & !(libc::NOTE_EXEC | libc::NOTE_EXIT) != 0 || flags == 0 {
            return Err(format!("unexpected process event: {flags:#x}"));
        }
        Ok(flags & libc::NOTE_EXIT != 0)
    }
    pub struct HelperWatch {
        fd: Kqueue,
        row: Row,
        identity: Identity,
        exited: bool,
    }
    impl HelperWatch {
        pub fn new(row: &Row) -> Result<Self, String> {
            let before = metadata(row.pid)?;
            let fd = Kqueue::new().map_err(|e| format!("kqueue: {e}"))?;
            let change = KEvent::new(
                row.pid as usize,
                EventFilter::EVFILT_PROC,
                EvFlags::EV_ADD | EvFlags::EV_CLEAR,
                FilterFlag::NOTE_EXEC | FilterFlag::NOTE_EXIT,
                0,
                0,
            );
            fd.kevent(&[change], &mut [], None)
                .map_err(|e| format!("kevent registration: {e}"))?;
            let after = metadata(row.pid)?;
            identity_matches(&after, &before)?;
            Ok(Self {
                fd,
                row: row.clone(),
                identity: before,
                exited: false,
            })
        }
        pub fn poll(&mut self, rows: &[Row]) -> Result<bool, String> {
            if let Some(row) = rows.iter().find(|row| row.pid == self.row.pid) {
                membership(row, &self.row)?;
            }
            let metadata_result = metadata(self.row.pid);
            if let Ok(current) = &metadata_result {
                identity_matches(current, &self.identity)?;
            }
            loop {
                let mut events = [KEvent::new(
                    0,
                    EventFilter::EVFILT_PROC,
                    EvFlags::empty(),
                    FilterFlag::empty(),
                    0,
                    0,
                )];
                let n = self
                    .fd
                    .kevent(
                        &[],
                        &mut events,
                        Some(libc::timespec {
                            tv_sec: 0,
                            tv_nsec: 0,
                        }),
                    )
                    .map_err(|e| format!("kevent poll: {e}"))?;
                if n == 0 {
                    break;
                }
                let event = &events[0];
                let allowed =
                    EvFlags::EV_ADD | EvFlags::EV_CLEAR | EvFlags::EV_EOF | EvFlags::EV_ONESHOT;
                if n != 1
                    || event.ident() != self.row.pid as usize
                    || event.filter() != Ok(EventFilter::EVFILT_PROC)
                    || event.flags().bits() & !allowed.bits() != 0
                {
                    return Err(format!(
                        "invalid kevent flags={:?} data={}",
                        event.flags(),
                        event.data()
                    ));
                }
                self.exited |= event_flags(event.fflags().bits())?;
            }
            if let Err(e) = metadata_result
                && !self.exited
            {
                return Err(format!("metadata unavailable without bound exit: {e}"));
            }
            Ok(self.exited)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        fn row() -> Row {
            Row {
                pid: 10,
                ppid: 5,
                pgid: 5,
                stat: "R".into(),
                start: "same second".into(),
                comm: "fallback".into(),
            }
        }
        #[test]
        fn fallback_running_is_not_exit() {
            let r = row();
            assert!(r.live());
            assert!(membership(&r, &r).is_ok());
            assert!(!event_flags(0).is_ok());
        }
        #[test]
        fn running_comm_fallback_remains_pending_with_kernel_witness() {
            let rows = super::super::snapshot().unwrap();
            let original = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
            let mut watch = HelperWatch::new(original).unwrap();
            let mut changed = rows.clone();
            let observed = changed.iter_mut().find(|r| r.pid == original.pid).unwrap();
            observed.stat = "R".into();
            observed.comm = "captured-fallback".into();
            assert!(!watch.poll(&changed).unwrap());
        }
        #[test]
        fn e_stat_parenthesized_comm_is_not_exit_with_live_witness() {
            let rows = super::super::snapshot().unwrap();
            let original = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
            let mut watch = HelperWatch::new(original).unwrap();
            let mut changed = rows.clone();
            let observed = changed.iter_mut().find(|r| r.pid == original.pid).unwrap();
            observed.stat = "E".into();
            observed.comm = "(captured-fallback)".into();
            assert!(!watch.poll(&changed).unwrap());
        }
        #[test]
        fn parent_changes_only_allow_reparenting_to_init() {
            let original = row();
            let mut observed = original.clone();
            observed.ppid = 7;
            observed.comm = "(fallback)".into();
            assert!(membership(&observed, &original).is_err());
            observed.ppid = 1;
            assert!(membership(&observed, &original).is_ok());
            observed.ppid = original.ppid;
            assert!(membership(&observed, &original).is_ok());
        }
        #[test]
        fn same_birth_different_path_rejected() {
            let a = Identity {
                sec: 1,
                usec: 1,
                path: b"/x".to_vec(),
            };
            let b = Identity {
                sec: 1,
                usec: 1,
                path: b"/y".to_vec(),
            };
            assert!(identity_matches(&b, &a).is_err());
        }
        #[test]
        fn event_policy_rejects_unknown_and_empty_but_accepts_exit_flag() {
            assert!(event_flags(0).is_err());
            assert!(event_flags(1).is_err());
            assert!(event_flags(libc::NOTE_EXIT | 1).is_err());
            assert_eq!(event_flags(libc::NOTE_EXIT), Ok(true));
        }
        #[test]
        fn unavailable_metadata_without_bound_exit_is_error() {
            let rows = super::super::snapshot().unwrap();
            let original = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
            let mut watch = HelperWatch::new(original).unwrap();
            // Private fault injection: an invalid PID forces metadata failure;
            // the queue still watches our living process and has no exit receipt.
            watch.row.pid = u32::MAX;
            let err = watch.poll(&rows).unwrap_err();
            assert!(
                err.contains("metadata unavailable without bound exit"),
                "{err}"
            );
        }
        #[test]
        fn living_witness_stays_pending_over_bounded_interval() {
            let rows = super::super::snapshot().unwrap();
            let original = rows.iter().find(|r| r.pid == std::process::id()).unwrap();
            let mut watch = HelperWatch::new(original).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_millis(100);
            loop {
                assert!(!watch.poll(&rows).unwrap());
                if std::time::Instant::now() >= until {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        #[test]
        fn combined_exec_exit_rejected() {
            assert!(event_flags(libc::NOTE_EXEC | libc::NOTE_EXIT).is_err());
        }
        #[test]
        fn precise_birth_reuse_rejected() {
            let a = Identity {
                sec: 1,
                usec: 1,
                path: b"/x".to_vec(),
            };
            let b = Identity {
                sec: 1,
                usec: 2,
                path: b"/x".to_vec(),
            };
            assert!(identity_matches(&b, &a).is_err());
        }
        #[test]
        fn wrong_group_rejected() {
            let a = row();
            let mut b = a.clone();
            b.pgid += 1;
            assert!(membership(&b, &a).is_err());
        }
    }
}
#[cfg(target_os = "macos")]
pub use darwin_watch::HelperWatch;
