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
pub fn helper_exited(rows: &[Row], identity: &Row) -> Result<bool, String> {
    match rows.iter().find(|r| r.pid == identity.pid) {
        None => Ok(true),
        Some(row)
            if row.pgid != identity.pgid
                || row.start != identity.start
                || row.comm != identity.comm =>
        {
            Err(format!("helper identity changed or escaped: {row:?}"))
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
