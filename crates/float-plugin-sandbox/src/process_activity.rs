//! Cumulative file-read and CPU counters of a sandbox child process.
//!
//! The offline renderer watches these while a plug-in loads samples or
//! wavetables after a state restore (ADR-0098 amendment, 2026-10-12). Reads and
//! CPU time show that a loader is still working; they never prove that it
//! finished, so callers keep the readiness warning.

use std::process::Child;
use std::time::Duration;

/// Counters read at one instant. Both only grow while the process lives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessActivity {
    /// Bytes the process read (from disk on macOS; through `read` calls,
    /// including cached files, on Linux and Windows).
    pub read_bytes: u64,
    /// User plus system CPU time.
    pub cpu_time: Duration,
}

/// Samples the counters of `child`, or `None` where the platform offers none
/// or the process has exited.
pub fn sample(child: &Child) -> Option<ProcessActivity> {
    platform::sample(child)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::ProcessActivity;
    use std::process::Child;
    use std::time::Duration;

    #[repr(C)]
    struct MachTimebase {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut MachTimebase) -> i32;
    }

    pub(super) fn sample(child: &Child) -> Option<ProcessActivity> {
        let pid = i32::try_from(child.id()).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: `info` is a writable rusage_info_v2 buffer, the flavor that
        // RUSAGE_INFO_V2 asks the kernel to fill.
        let status = unsafe {
            libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V2,
                info.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: the kernel filled the buffer when proc_pid_rusage returned 0.
        let info = unsafe { info.assume_init() };
        // CPU times are Mach absolute-time units: nanoseconds on Intel, about
        // 41.7 ns per unit on Apple silicon.
        let mut timebase = MachTimebase { numer: 0, denom: 0 };
        // SAFETY: `timebase` is a valid, writable mach_timebase_info_data_t.
        if unsafe { mach_timebase_info(&mut timebase) } != 0 || timebase.denom == 0 {
            return None;
        }
        let ticks = u128::from(info.ri_user_time) + u128::from(info.ri_system_time);
        let nanos = ticks * u128::from(timebase.numer) / u128::from(timebase.denom);
        Some(ProcessActivity {
            read_bytes: info.ri_diskio_bytesread,
            cpu_time: Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX)),
        })
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::ProcessActivity;
    use std::process::Child;
    use std::time::Duration;

    pub(super) fn sample(child: &Child) -> Option<ProcessActivity> {
        let pid = child.id();
        let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // SAFETY: sysconf has no preconditions.
        let ticks_per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        parse(&io, &stat, u64::try_from(ticks_per_second).ok()?)
    }

    /// `rchar` counts every byte read, cached or not; `read_bytes` misses
    /// libraries already in the page cache.
    pub(super) fn parse(io: &str, stat: &str, ticks_per_second: u64) -> Option<ProcessActivity> {
        if ticks_per_second == 0 {
            return None;
        }
        let read_bytes = io
            .lines()
            .find_map(|line| line.strip_prefix("rchar:"))
            .and_then(|value| value.trim().parse().ok())?;
        // Fields after the parenthesized command name; utime and stime are
        // fields 14 and 15 of the whole line.
        let after_name = &stat[stat.rfind(')')? + 1..];
        let fields: Vec<&str> = after_name.split_whitespace().collect();
        let utime: u64 = fields.get(11)?.parse().ok()?;
        let stime: u64 = fields.get(12)?.parse().ok()?;
        let ticks = u128::from(utime + stime);
        let nanos = ticks * 1_000_000_000 / u128::from(ticks_per_second);
        Some(ProcessActivity {
            read_bytes,
            cpu_time: Duration::from_nanos(u64::try_from(nanos).ok()?),
        })
    }
}

#[cfg(windows)]
mod platform {
    use super::ProcessActivity;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessIoCounters, GetProcessTimes, IO_COUNTERS,
    };

    fn filetime_100ns(time: &FILETIME) -> u64 {
        (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
    }

    pub(super) fn sample(child: &Child) -> Option<ProcessActivity> {
        let handle = child.as_raw_handle();
        let mut io = IO_COUNTERS {
            ReadOperationCount: 0,
            WriteOperationCount: 0,
            OtherOperationCount: 0,
            ReadTransferCount: 0,
            WriteTransferCount: 0,
            OtherTransferCount: 0,
        };
        let empty = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (empty, empty, empty, empty);
        // SAFETY: `handle` is the live process handle owned by `child`; every
        // out-pointer refers to a writable local.
        let ok = unsafe {
            GetProcessIoCounters(handle, &mut io) != 0
                && GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0
        };
        if !ok {
            return None;
        }
        let hundred_ns = filetime_100ns(&kernel) + filetime_100ns(&user);
        Some(ProcessActivity {
            read_bytes: io.ReadTransferCount,
            cpu_time: Duration::from_nanos(hundred_ns.saturating_mul(100)),
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod platform {
    use super::ProcessActivity;
    use std::process::Child;

    pub(super) fn sample(_child: &Child) -> Option<ProcessActivity> {
        None
    }
}

/// Decides when a set of loading processes has gone quiet.
///
/// The wait lasts at least `floor`. After that it continues while any process
/// read at least `read_threshold` bytes or used `cpu_threshold` of one core
/// within a sampling window, and ends once all stayed below both for `quiet`.
/// `ceiling` bounds the whole wait.
#[derive(Clone, Debug)]
pub struct LoadSettle {
    floor: Duration,
    quiet: Duration,
    ceiling: Duration,
    read_threshold_per_second: f64,
    cpu_threshold: f64,
    last_active: Duration,
    previous: Vec<Option<(Duration, ProcessActivity)>>,
    observed: bool,
}

/// Why a settling wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleState {
    /// Keep waiting.
    Waiting,
    /// The floor passed and every process stayed quiet for the quiet period,
    /// or no counters were available.
    Quiet,
    /// The ceiling passed while a process was still active.
    Ceiling,
}

impl LoadSettle {
    /// Settling rules for `processes` children.
    pub fn new(processes: usize, floor: Duration, quiet: Duration, ceiling: Duration) -> Self {
        Self {
            floor,
            quiet,
            ceiling: ceiling.max(floor),
            // 1 MiB/s of reads or half a core: a sample loader, not a silent
            // block loop (3-6 % of a core when measured on Kontakt 8).
            read_threshold_per_second: 1024.0 * 1024.0,
            cpu_threshold: 0.5,
            last_active: Duration::ZERO,
            previous: vec![None; processes],
            observed: false,
        }
    }

    /// Records one sample per process at `elapsed` since the wait began and
    /// returns whether to keep waiting.
    pub fn observe(
        &mut self,
        elapsed: Duration,
        samples: &[Option<ProcessActivity>],
    ) -> SettleState {
        for (slot, sample) in self.previous.iter_mut().zip(samples) {
            let Some(sample) = *sample else {
                *slot = None;
                continue;
            };
            if let Some((then, before)) = *slot {
                let window = elapsed.saturating_sub(then).as_secs_f64();
                if window > 0.0 {
                    self.observed = true;
                    let read = sample.read_bytes.saturating_sub(before.read_bytes) as f64 / window;
                    let cpu = sample
                        .cpu_time
                        .saturating_sub(before.cpu_time)
                        .as_secs_f64()
                        / window;
                    if read >= self.read_threshold_per_second || cpu >= self.cpu_threshold {
                        self.last_active = elapsed;
                    }
                }
            }
            *slot = Some((elapsed, sample));
        }
        if elapsed < self.floor {
            return SettleState::Waiting;
        }
        if !self.observed {
            // No counters on this platform or process: the floor alone applies.
            return SettleState::Quiet;
        }
        if elapsed.saturating_sub(self.last_active) >= self.quiet {
            return SettleState::Quiet;
        }
        if elapsed >= self.ceiling {
            SettleState::Ceiling
        } else {
            SettleState::Waiting
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(read_mb: u64, cpu_ms: u64) -> Option<ProcessActivity> {
        Some(ProcessActivity {
            read_bytes: read_mb * 1024 * 1024,
            cpu_time: Duration::from_millis(cpu_ms),
        })
    }

    fn secs(value: f64) -> Duration {
        Duration::from_secs_f64(value)
    }

    #[test]
    fn a_sample_load_extends_the_wait_until_reads_stop() {
        // Kontakt 8 read 4-9 MB per half second for ~13 s after a state restore.
        let mut settle = LoadSettle::new(1, secs(5.0), secs(1.5), secs(120.0));
        let mut read = 0;
        let mut t = 0.0;
        let mut ended = None;
        while ended.is_none() {
            if t < 13.0 {
                read += 2;
            }
            match settle.observe(secs(t), &[at(read, (t * 50.0) as u64)]) {
                SettleState::Waiting => {}
                state => ended = Some((state, t)),
            }
            t += 0.25;
        }
        let (state, t) = ended.unwrap();
        assert_eq!(state, SettleState::Quiet);
        assert!((14.0..15.0).contains(&t), "ended at {t}");
    }

    #[test]
    fn an_idle_plugin_waits_only_for_the_floor() {
        let mut settle = LoadSettle::new(2, secs(5.0), secs(1.5), secs(120.0));
        let mut t = 0.0;
        loop {
            let state = settle.observe(secs(t), &[at(10, 100), at(3, 40)]);
            if state != SettleState::Waiting {
                assert_eq!(state, SettleState::Quiet);
                break;
            }
            t += 0.25;
        }
        assert!((5.0..5.3).contains(&t), "ended at {t}");
    }

    #[test]
    fn heavy_cpu_counts_as_loading_and_the_ceiling_bounds_the_wait() {
        let mut settle = LoadSettle::new(1, secs(1.0), secs(1.5), secs(3.0));
        let mut t = 0.0;
        let mut state = SettleState::Waiting;
        while state == SettleState::Waiting {
            // A full core of decompression, no file reads.
            state = settle.observe(secs(t), &[at(0, (t * 1000.0) as u64)]);
            t += 0.25;
        }
        assert_eq!(state, SettleState::Ceiling);
        assert!(t <= 3.3, "ended at {t}");
    }

    #[test]
    fn without_counters_the_floor_alone_applies() {
        let mut settle = LoadSettle::new(1, secs(5.0), secs(1.5), secs(120.0));
        assert_eq!(settle.observe(secs(4.9), &[None]), SettleState::Waiting);
        assert_eq!(settle.observe(secs(5.0), &[None]), SettleState::Quiet);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_counters_parse_rchar_and_cpu_ticks() {
        let io = "rchar: 4096\nwchar: 10\nread_bytes: 0\n";
        let stat = "123 (float plugin host) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0";
        let parsed = platform::parse(io, stat, 100).unwrap();
        assert_eq!(parsed.read_bytes, 4096);
        assert_eq!(parsed.cpu_time, Duration::from_secs(3));
    }

    #[test]
    fn this_process_reports_counters_where_supported() {
        let child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
            .args(if cfg!(windows) {
                &["/C", "ping -n 2 127.0.0.1 > NUL"][..]
            } else {
                &["1"][..]
            })
            .spawn()
            .unwrap();
        let sampled = sample(&child);
        let mut child = child;
        let _ = child.wait();
        if cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            assert!(sampled.is_some());
        }
    }
}
