//! Process-isolated foreign plug-in sandbox control and RT bridge primitives.
//!
//! The Phase 4 deterministic test tenant is a stereo gain plus fixed-delay
//! processor running in a child process. Host and child exchange fixed-size
//! audio blocks through a locked memory mapping.

#![deny(missing_docs)]

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(feature = "vst3-child", feature = "au-child"))]
use std::pin::Pin;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod editor_stacking;
/// Whether this platform provides scoped native editor capture and input.
/// Other hosting, parameter editing and VST3 preset operations remain independent.
pub fn editor_computer_use_supported() -> bool {
    native_editor::NativeEditor::computer_use_supported()
}

mod native_computer;
mod native_editor;
pub use native_computer::PluginEditorInput;
pub mod process_activity;

#[cfg(windows)]
struct AudioWorkerScheduling {
    mmcss_handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl AudioWorkerScheduling {
    fn enter_pro_audio() -> Option<Self> {
        use windows_sys::Win32::System::Threading::{
            AVRT_PRIORITY_HIGH, AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
            AvSetMmThreadPriority,
        };

        const PRO_AUDIO: [u16; 10] = [80, 114, 111, 32, 65, 117, 100, 105, 111, 0];
        let mut task_index = 0_u32;
        // SAFETY: `PRO_AUDIO` is a static NUL-terminated UTF-16 string and
        // `task_index` is a valid out pointer. The returned handle belongs to
        // this worker thread and is released by `Drop` on the same thread.
        let handle = unsafe {
            AvSetMmThreadCharacteristicsW(PRO_AUDIO.as_ptr(), std::ptr::addr_of_mut!(task_index))
        };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` was returned for the current thread immediately
        // above and remains valid until it is reverted.
        if unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_HIGH) } == 0 {
            // SAFETY: the unsuccessful priority request does not consume the
            // characteristics handle, so this balances the successful opt-in.
            let _ = unsafe { AvRevertMmThreadCharacteristics(handle) };
            return None;
        }
        Some(Self {
            mmcss_handle: handle,
        })
    }
}

#[cfg(windows)]
impl Drop for AudioWorkerScheduling {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::AvRevertMmThreadCharacteristics;

        // SAFETY: this guard is created, held, and dropped by one processing
        // worker; the handle is non-null and has not previously been reverted.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.mmcss_handle) };
    }
}

#[cfg(not(windows))]
struct AudioWorkerScheduling;

#[cfg(not(windows))]
impl AudioWorkerScheduling {
    fn enter_pro_audio() -> Option<Self> {
        None
    }
}

/// Initializes the helper's AppKit policy before a vendor plug-in is loaded.
///
/// The child binary calls this at process entry so plug-in code never makes the
/// sandbox appear as a regular Dock application.
pub fn initialize_plugin_host_app() {
    native_editor::NativeEditor::prepare_appkit();
}

use memmap2::{MmapMut, MmapOptions};
use thiserror::Error;

/// Fixed processing quantum used by the sandbox bridge.
pub const DEFAULT_SANDBOX_BLOCK_FRAMES: usize = 128;
/// Maximum block size supported by the sandbox shared-memory transport.
pub const MAX_SANDBOX_BLOCK_FRAMES: usize = 1024;
/// Number of fixed blocks in the shared-memory ring.
pub const SANDBOX_RING_BLOCKS: usize = 8;
/// Fixed cross-process transport latency used to make jitter PDC deterministic.
pub const SANDBOX_TRANSPORT_LATENCY_BLOCKS: u32 = 1;

const CHANNELS: usize = 2;
/// Maximum number of fixed audio buses carried by one sandbox mapping.
pub const MAX_AUDIO_BUSES: usize = 16;
const MAX_BUS_CHANNELS: usize = 2;
const BLOCK_SAMPLES: usize = MAX_SANDBOX_BLOCK_FRAMES * CHANNELS;
const MAX_SANDBOX_LATENCY_SAMPLES: usize = 4_096;
const HEADER_U64: usize = 8;
const INPUT_BASE: usize = 64;
const RING_SAMPLES: usize = SANDBOX_RING_BLOCKS * BLOCK_SAMPLES;
const OUTPUT_BASE: usize = INPUT_BASE + RING_SAMPLES * std::mem::size_of::<AtomicU32>();
const AUDIO_MAP_LEN: usize = OUTPUT_BASE + RING_SAMPLES * std::mem::size_of::<AtomicU32>();

const RESTART_COMPONENT_FLAGS: usize = 48;
// Component-handler restart requests are raised by the VST3 worker-side SDK
// callback. The worker acknowledges `RESTART_PAUSE_REQUEST` before the child
// main thread invokes the SDK lifecycle cycle, then clears it to resume audio.
//
// The same word carries the plug-in's `Vst::RestartFlags`, which occupy the low
// bits (kParamTitlesChanged = 1 << 4, kMidiCCAssignmentChanged = 1 << 5, ...).
// Host control bits therefore live in the top bits; the SDK callback masks the
// plug-in's value to `VST3_RESTART_PLUGIN_MASK` so it can never raise them.
// Sharing bits 4 and 5 used to park the worker forever whenever Kontakt 8
// renamed its parameters after loading an instrument.
const RESTART_PAUSE_REQUEST: u32 = 1 << 30;
const RESTART_PAUSED: u32 = 1 << 31;
/// Bits a plug-in may set through `IComponentHandler::restartComponent`.
const VST3_RESTART_PLUGIN_MASK: u32 = 0xffff;
const _: () = assert!(RESTART_PAUSE_REQUEST & VST3_RESTART_PLUGIN_MASK == 0);
const _: () = assert!(RESTART_PAUSED & VST3_RESTART_PLUGIN_MASK == 0);
static SANDBOX_DIAGNOSTICS_ENABLED: OnceLock<bool> = OnceLock::new();
static NEXT_SANDBOX_DIAGNOSTIC_ID: AtomicU64 = AtomicU64::new(1);
const LATENCY_CLAMPED: usize = 52;
const RAW_LATENCY_SAMPLES: usize = 56;

/// Maximum parameter changes recorded per block.
pub const MAX_BLOCK_PARAM_EVENTS: usize = 256;
const PARAM_EVENT_SIZE: usize = 16; // parameter_id (4) + sample_offset (4) + value (8)
const PARAM_EVENTS_COUNT_BASE: usize = AUDIO_MAP_LEN;
const PARAM_EVENTS_DATA_BASE: usize =
    PARAM_EVENTS_COUNT_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
const NOTE_EVENTS_COUNT_BASE: usize =
    PARAM_EVENTS_DATA_BASE + SANDBOX_RING_BLOCKS * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE;
const NOTE_EVENT_SIZE: usize = 12;
const NOTE_EVENTS_DATA_BASE: usize =
    NOTE_EVENTS_COUNT_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
/// Fixed-capacity event ring for native editor callbacks.
pub const MAX_EDITOR_EVENTS: usize = 128;
const EDITOR_EVENT_SEQUENCE: usize =
    NOTE_EVENTS_DATA_BASE + SANDBOX_RING_BLOCKS * MAX_BLOCK_PARAM_EVENTS * NOTE_EVENT_SIZE;
const EDITOR_EVENT_SIZE: usize = 32; // sequence + kind/id + value + gesture id
const EDITOR_EVENTS_DATA_BASE: usize = EDITOR_EVENT_SEQUENCE + std::mem::size_of::<AtomicU64>();
const LEGACY_MAP_LEN: usize = EDITOR_EVENTS_DATA_BASE + MAX_EDITOR_EVENTS * EDITOR_EVENT_SIZE;
const BUS_HEADER_BASE: usize = LEGACY_MAP_LEN;
const BUS_FRAME_COUNTS_BASE: usize = BUS_HEADER_BASE + 16;
const BUS_DESCRIPTOR_BASE: usize =
    BUS_FRAME_COUNTS_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU32>();
const BUS_DESCRIPTOR_SIZE: usize = 32;
const BUS_RING_SAMPLES: usize = SANDBOX_RING_BLOCKS * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS;
const BUS_INPUT_BASE: usize = BUS_DESCRIPTOR_BASE + MAX_AUDIO_BUSES * BUS_DESCRIPTOR_SIZE;
const BUS_OUTPUT_BASE: usize = BUS_INPUT_BASE + MAX_AUDIO_BUSES * BUS_RING_SAMPLES * 4;
/// Size in bytes of one transport info block.
pub const TRANSPORT_INFO_SIZE: usize = 88;
const TRANSPORT_DATA_BASE: usize = BUS_OUTPUT_BASE + MAX_AUDIO_BUSES * BUS_RING_SAMPLES * 4;
// Per-slot input generation tags. Zero means "being rewritten"; otherwise the
// slot holds the parameter/note events of exactly that input sequence. Children
// validate the tag before and after copying events, like the output ring.
const INPUT_GENERATION_BASE: usize =
    TRANSPORT_DATA_BASE + SANDBOX_RING_BLOCKS * TRANSPORT_INFO_SIZE;
const INPUT_EVENT_STATS_BASE: usize =
    INPUT_GENERATION_BASE + SANDBOX_RING_BLOCKS * std::mem::size_of::<AtomicU64>();
const INPUT_STAT_RECOVERED_BLOCKS: usize = 0;
const INPUT_STAT_LOST_BLOCKS: usize = 1;
const INPUT_STAT_DROPPED_EVENTS: usize = 2;
const INPUT_EVENT_STAT_COUNT: usize = 3;
const EDITOR_PROTECTED_SEQUENCE: usize =
    INPUT_EVENT_STATS_BASE + INPUT_EVENT_STAT_COUNT * std::mem::size_of::<AtomicU64>();
const EDITOR_VENDOR_SEQUENCE: usize = EDITOR_PROTECTED_SEQUENCE + 8;
const EDITOR_ACTIVE_GESTURES: usize = EDITOR_VENDOR_SEQUENCE + 8;
/// Space presses captured by the native editor window (child adds, host takes a bounded amount).
/// Deliberately outside the gesture ring: it carries no parameter state and must never make a
/// capture uncertain or look like an unrecognized event.
const EDITOR_TRANSPORT_TOGGLES: usize = EDITOR_ACTIVE_GESTURES + 8;
const MAP_LEN: usize = EDITOR_TRANSPORT_TOGGLES + 8;
const _: () = assert!(INPUT_GENERATION_BASE.is_multiple_of(std::mem::align_of::<AtomicU64>()));
/// Oldest skipped input generation a child can still recover, relative to the
/// latest one. Publishing sequence `s` invalidates the slot of `s - 7` (the
/// slot `s + 1` reuses), so `latest - 6` is the oldest slot that can be intact.
const INPUT_CATCH_UP_WINDOW: u64 = SANDBOX_RING_BLOCKS as u64 - 2;

// The transport-info seqlock occupies bytes 52..56 of each transport-info slot. The
// final aligned u64 (bytes 56..64) tags the audio payload generation written
// for that ring slot. Transport-info writes intentionally leave it untouched.
const OUTPUT_BLOCK_SEQUENCE_OFFSET: usize = 56;
const _: () = assert!(
    (TRANSPORT_DATA_BASE + OUTPUT_BLOCK_SEQUENCE_OFFSET)
        .is_multiple_of(std::mem::align_of::<AtomicU64>())
);

fn bus_descriptor_offset(direction: SandboxBusDirection, index: usize) -> usize {
    BUS_DESCRIPTOR_BASE + ((direction as usize - 1) * MAX_AUDIO_BUSES + index) * BUS_DESCRIPTOR_SIZE
}

const INPUT_SEQUENCE: usize = 0;
const OUTPUT_SEQUENCE: usize = 8;
const INPUT_FRAMES: usize = 16;
const HEALTH: usize = 20;
const CHILD_DELAY_SAMPLES: usize = 24;
const HEARTBEAT_SEQUENCE: usize = 32;
static NEXT_TRANSPORT_ID: AtomicUsize = AtomicUsize::new(1);
#[cfg(windows)]
static WINDOWS_WORKING_SET_LOCK: Mutex<()> = Mutex::new(());
const GAIN_BITS: usize = 40;
const DETERMINISTIC_GAIN_TENANT: &str = "builtin-test:dev.floatdaw.sandbox-gain";
const DETERMINISTIC_MULTIBUS_TENANT: &str = "builtin-test:dev.floatdaw.sandbox-multibus";
const VST3_TENANT: &str = "vst3:bundle";
const AU_TENANT: &str = "au:audio-component-effect";
/// Child heartbeat cadence used by sandbox audio loops.
pub const SANDBOX_HEARTBEAT_PERIOD: Duration = Duration::from_millis(100);
/// Service-side heartbeat deadline after which a live child is bypassed as unhealthy.
///
/// A stale heartbeat alone is not proof of a hang: sample players stall their
/// processing thread for seconds while loading an instrument. Past this
/// deadline the processor is bypassed but the child and its state are kept.
pub const SANDBOX_HEARTBEAT_DEADLINE: Duration = Duration::from_millis(500);
/// Heartbeat staleness after which a live child is treated as hung and crashed.
///
/// Kontakt 8 loading Studio Drummer's full kit keeps both its processing and
/// main threads busy for well over ten seconds, so this is deliberately long;
/// shorter stalls only bypass the processor.
pub const SANDBOX_HANG_DEADLINE: Duration = Duration::from_secs(90);
/// Maximum time allowed for a foreign plug-in child to report its ready message.
///
/// Large sample players (for example Kontakt 8 AU, ~3.9 s cold open measured by
/// `auval`) routinely exceed a few seconds before their first READY line.
pub const SANDBOX_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

const HEALTH_AVAILABLE: u32 = 1;
const HEALTH_BYPASSED_UNHEALTHY: u32 = 2;
const HEALTH_CRASHED: u32 = 3;
const HEALTH_UNAVAILABLE: u32 = 4;
const HEALTH_INTENTIONALLY_CLOSED: u32 = 5;

/// A transient parent-side underrun bypass must not terminate the child. The
/// supervisor may restore availability on its next health poll.
const fn child_process_health_allows_work(value: u32) -> bool {
    value == HEALTH_AVAILABLE || value == HEALTH_BYPASSED_UNHEALTHY
}

fn mark_crashed_unless_intentionally_closed(health: &AtomicU32) {
    let mut current = health.load(Ordering::Acquire);
    while current != HEALTH_INTENTIONALLY_CLOSED {
        match health.compare_exchange(current, HEALTH_CRASHED, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

#[cfg(test)]
mod child_shutdown_health_tests {
    use super::{HEALTH_AVAILABLE, HEALTH_CRASHED, HEALTH_INTENTIONALLY_CLOSED};
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn expected_shutdown_race_does_not_overwrite_intentionally_closed_health() {
        let health = AtomicU32::new(HEALTH_INTENTIONALLY_CLOSED);
        super::mark_crashed_unless_intentionally_closed(&health);
        assert_eq!(health.load(Ordering::Acquire), HEALTH_INTENTIONALLY_CLOSED);
    }

    #[test]
    fn unexpected_control_failure_marks_a_live_child_crashed() {
        let health = AtomicU32::new(HEALTH_AVAILABLE);
        super::mark_crashed_unless_intentionally_closed(&health);
        assert_eq!(health.load(Ordering::Acquire), HEALTH_CRASHED);
    }
}

/// Sandbox lifecycle, shared-memory, and IPC failures.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// Child process I/O failed.
    #[error("sandbox process I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// Shared-memory mapping failed.
    #[error("sandbox shared memory failed: {0}")]
    SharedMemory(String),
    /// The child exited or did not report readiness.
    #[error("sandbox process is not healthy")]
    Unhealthy,
    /// A parameter was not known by the tenant.
    #[error("unknown sandbox parameter {0}")]
    UnknownParameter(String),
}

/// VST3 process mode selected when an SDK-backed child starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vst3ProcessMode {
    /// Device-paced processing. This remains the default for live graphs.
    #[default]
    Realtime,
    /// Non-realtime processing used by offline file renders.
    Offline,
}

impl Vst3ProcessMode {
    /// Returns the child-process argument spelling for this mode.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Offline => "offline",
        }
    }

    /// Parses a command-line spelling supported by the VST3 child.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "realtime" => Some(Self::Realtime),
            "offline" => Some(Self::Offline),
            _ => None,
        }
    }
}

/// Preparation values used when starting an SDK-backed child.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxPrepareOptions {
    /// Project sample rate passed to the plug-in instance.
    pub sample_rate: f64,
    /// Maximum processing block in frames.
    pub max_block_frames: usize,
    /// VST3 processing mode for this child.
    pub vst3_process_mode: Vst3ProcessMode,
    /// Request Audio Unit's `kAudioUnitProperty_OfflineRender` before initialize.
    pub offline_rendering: bool,
    /// Bounded child startup wait.
    pub startup_timeout: Duration,
}

impl Default for SandboxPrepareOptions {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            max_block_frames: DEFAULT_SANDBOX_BLOCK_FRAMES,
            vst3_process_mode: Vst3ProcessMode::Realtime,
            offline_rendering: false,
            startup_timeout: SANDBOX_STARTUP_TIMEOUT,
        }
    }
}

impl SandboxPrepareOptions {
    fn validated(self) -> Result<Self, SandboxError> {
        if !self.sample_rate.is_finite()
            || self.sample_rate <= 0.0
            || self.max_block_frames == 0
            || self.max_block_frames > MAX_SANDBOX_BLOCK_FRAMES
            || self.startup_timeout.is_zero()
        {
            return Err(SandboxError::SharedMemory(
                "invalid sandbox preparation options".to_owned(),
            ));
        }
        Ok(self)
    }
}

/// Coarse health state surfaced to UI and AI layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginHealth {
    /// Child process heartbeat is fresh.
    Available,
    /// RT has bypassed the child after deadline misses, but a later poll may recover.
    BypassedUnhealthy,
    /// Child process exited unexpectedly or stopped heartbeating while still alive.
    Crashed,
    /// The plug-in could not be instantiated or is missing from the host environment.
    Unavailable,
    /// The engine deliberately closed the instance, for example during graph teardown.
    IntentionallyClosed,
}

/// Outcome of restoring state into a sandboxed plug-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginStateRestoreOutcome {
    /// The processor and any available controller accepted the state.
    Complete,
    /// The processor accepted its state, but the controller rejected the same
    /// component-state stream. Audio processing remains restored; editor state
    /// may not reflect the processor until the plug-in synchronizes it.
    ControllerStateRejected,
}

fn parse_state_restore_response(response: &str) -> Result<PluginStateRestoreOutcome, SandboxError> {
    match response {
        "ok" => Ok(PluginStateRestoreOutcome::Complete),
        "ok controller_state_rejected" => Ok(PluginStateRestoreOutcome::ControllerStateRejected),
        _ => Err(SandboxError::SharedMemory(format!(
            "load state failed: {response}"
        ))),
    }
}

impl PluginHealth {
    fn from_code(value: u32) -> Self {
        match value {
            HEALTH_AVAILABLE => Self::Available,
            HEALTH_BYPASSED_UNHEALTHY => Self::BypassedUnhealthy,
            HEALTH_CRASHED => Self::Crashed,
            HEALTH_INTENTIONALLY_CLOSED => Self::IntentionallyClosed,
            _ => Self::Unavailable,
        }
    }

    const fn code(self) -> u32 {
        match self {
            Self::Available => HEALTH_AVAILABLE,
            Self::BypassedUnhealthy => HEALTH_BYPASSED_UNHEALTHY,
            Self::Crashed => HEALTH_CRASHED,
            Self::Unavailable => HEALTH_UNAVAILABLE,
            Self::IntentionallyClosed => HEALTH_INTENTIONALLY_CLOSED,
        }
    }
}

/// Non-RT supervisor for one foreign plug-in sandbox process.
pub struct SandboxSupervisor {
    child: Child,
    stdin: Option<ChildStdin>,
    last_heartbeat: Instant,
    heartbeat_timeout: Duration,
    health: PluginHealth,
    intentional_shutdown: bool,
}

/// Waits for the next control line while keeping the child's main thread responsive.
///
/// On Windows the wait wakes for Win32 messages too, in 1 ms slices, so plug-in
/// threads that `SendMessage` to main-thread windows are serviced immediately
/// instead of once per command-poll period.
#[cfg(feature = "vst3-child")]
fn recv_vst3_command(
    commands: &std::sync::mpsc::Receiver<String>,
    timeout: Duration,
) -> Result<String, std::sync::mpsc::RecvTimeoutError> {
    #[cfg(windows)]
    {
        let deadline = Instant::now() + timeout;
        loop {
            match commands.try_recv() {
                Ok(command) => return Ok(command),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return Err(std::sync::mpsc::RecvTimeoutError::Disconnected);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(std::sync::mpsc::RecvTimeoutError::Timeout);
            }
            native_editor::NativeEditor::wait_for_main_thread_messages(
                (deadline - now).min(Duration::from_millis(1)),
            );
        }
    }
    #[cfg(not(windows))]
    commands.recv_timeout(timeout)
}

/// Ties a sandbox child's lifetime to this process on Windows.
///
/// Unix children notice reparenting (`ParentWatch`), but a Windows process
/// keeps running when its parent dies. Every child is placed in one
/// process-wide Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; the job
/// handle is intentionally never closed, so the OS kills the remaining plug-in
/// hosts exactly when the DAW process ends, including on a crash or kill.
#[cfg(windows)]
fn contain_child(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    // The raw job handle is stored as an integer so the static is Send + Sync.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        // SAFETY: CreateJobObjectW accepts null security attributes and name.
        // The limit struct is plain data, zero-initialised before use, and is
        // passed with its exact size. The handle is owned by this static.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            (configured != 0).then_some(job as isize)
        }
    });
    if let Some(job) = *job {
        // SAFETY: `job` is the live job handle above and the child handle is
        // valid for the lifetime of `child`. Failure (e.g. the child already
        // exited) leaves the child uncontained, which is the previous behaviour.
        unsafe {
            AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
        }
    }
}

/// Unix children watch their parent themselves; see `ParentWatch`.
#[cfg(not(windows))]
fn contain_child(_child: &Child) {}

/// Creates the command for a sandbox host process. On Windows the host is spawned with
/// `CREATE_NO_WINDOW` so a GUI-subsystem DAW does not pop up a console per plug-in host.
fn sandbox_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    // The child floats its native editor windows while this (host) process is
    // foreground; see `editor_stacking`.
    command.env(
        editor_stacking::HOST_PID_ENV,
        std::process::id().to_string(),
    );
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = command;
        command.creation_flags(0x0800_0000);
        command
    };
    command
}

impl SandboxSupervisor {
    /// Spawns one sandbox process for one plug-in tenant.
    pub fn spawn(
        executable: impl AsRef<Path>,
        tenant: &str,
        heartbeat_timeout: Duration,
    ) -> Result<Self, SandboxError> {
        let mut child = sandbox_command(executable.as_ref())
            .arg("--tenant")
            .arg(tenant)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        contain_child(&child);
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim() != "ready" {
            return Err(SandboxError::Unhealthy);
        }
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            last_heartbeat: Instant::now(),
            heartbeat_timeout,
            health: PluginHealth::Available,
            intentional_shutdown: false,
        })
    }

    /// Polls process state. This is a Service-side operation and is not RT safe.
    pub fn poll_health(&mut self) -> PluginHealth {
        self.health = match self.child.try_wait() {
            Ok(Some(_)) | Err(_) if self.intentional_shutdown => PluginHealth::IntentionallyClosed,
            Ok(Some(_)) | Err(_) => PluginHealth::Crashed,
            Ok(None) if self.last_heartbeat.elapsed() <= self.heartbeat_timeout => {
                PluginHealth::Available
            }
            Ok(None) => PluginHealth::Crashed,
        };
        self.health
    }

    /// Sends a shutdown request and waits for child teardown.
    pub fn shutdown(mut self) -> Result<(), SandboxError> {
        self.intentional_shutdown = true;
        self.health = PluginHealth::IntentionallyClosed;
        if let Some(stdin) = &mut self.stdin {
            stdin.write_all(b"quit\n")?;
        }
        let _status = self.child.wait()?;
        Ok(())
    }
}

impl Drop for SandboxSupervisor {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// One sample-accurate parameter event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxParameterEvent {
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// Stable numeric parameter identifier.
    pub parameter_id: u32,
    /// Display-domain value.
    pub value: f64,
}

/// Flag indicating transport playback is running.
pub const TRANSPORT_FLAG_PLAYING: u32 = 1 << 0;
/// Flag indicating transport recording is active.
pub const TRANSPORT_FLAG_RECORDING: u32 = 1 << 1;
/// Flag indicating transport loop / cycle is active.
pub const TRANSPORT_FLAG_CYCLING: u32 = 1 << 2;
/// Flag indicating transport musical and tempo data is valid.
pub const TRANSPORT_FLAG_VALID: u32 = 1 << 3;

/// Real-time transport context transferred to plug-in child processes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SandboxTransportInfo {
    /// Sample rate in Hz.
    pub sample_rate: f64,
    /// Musical tempo in BPM.
    pub tempo: f64,
    /// Project timeline position in audio frames/samples.
    pub project_time_samples: i64,
    /// Musical position in quarter-note beats.
    pub project_time_music: f64,
    /// Musical position of the start of the current measure/bar in quarter-note beats.
    pub bar_position_music: f64,
    /// Time signature numerator (e.g. 4 for 4/4).
    pub time_sig_numerator: i32,
    /// Time signature denominator (e.g. 4 for 4/4).
    pub time_sig_denominator: i32,
    /// Transport state bitflags (`TRANSPORT_FLAG_PLAYING`, `TRANSPORT_FLAG_RECORDING`, etc.).
    pub flags: u32,
    /// Reserved for alignment.
    pub _reserved: [u32; 3],
    /// Cycle start in quarter-note beats, valid when CYCLING is set.
    pub cycle_start_music: f64,
    /// Cycle end in quarter-note beats, valid when CYCLING is set.
    pub cycle_end_music: f64,
    /// Engine timeline relocation epoch, independent of skipped child blocks.
    pub timeline_epoch: u64,
}

const _: () = assert!(std::mem::size_of::<SandboxTransportInfo>() == TRANSPORT_INFO_SIZE);

impl Default for SandboxTransportInfo {
    fn default() -> Self {
        Self {
            sample_rate: 44100.0,
            tempo: 120.0,
            project_time_samples: 0,
            project_time_music: 0.0,
            bar_position_music: 0.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            flags: TRANSPORT_FLAG_VALID,
            _reserved: [0; 3],
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
            timeline_epoch: 0,
        }
    }
}

/// One sample-accurate MIDI note event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxNoteEvent {
    /// Zero-based MIDI channel index (0..=15).
    pub channel: u8,
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// MIDI key number.
    pub key: u8,
    /// MIDI velocity; ignored for note-off.
    pub velocity: u8,
    /// True for note-on and false for note-off.
    pub note_on: bool,
}

/// One sample-accurate raw MIDI 1.0 event delivered across the sandbox bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxMidiEvent {
    /// Block-local sample offset.
    pub sample_offset: u32,
    /// Complete channel-message bytes.
    pub data: [u8; 3],
}

/// Direction of an audio bus in the fixed sandbox transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[repr(u32)]
pub enum SandboxBusDirection {
    /// Audio entering the plug-in.
    Input = 1,
    /// Audio leaving the plug-in.
    Output = 2,
}

/// Role of an audio bus in the fixed sandbox transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[repr(u32)]
pub enum SandboxBusRole {
    /// Primary program input or output.
    Main = 1,
    /// Auxiliary input, conventionally a sidechain.
    Sidechain = 2,
    /// Auxiliary output.
    Auxiliary = 3,
}

/// One preallocated audio bus described in the child ready message.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct SandboxBusDescriptor {
    /// Zero-based bus index in its direction.
    pub index: u32,
    /// Input or output direction.
    pub direction: SandboxBusDirection,
    /// Main, sidechain, or auxiliary role.
    pub role: SandboxBusRole,
    /// Number of interleaved channels on this bus. Only one and two are valid.
    pub channels: u32,
    /// Whether the bus is active in the current negotiated layout.
    pub active: bool,
    /// Host-visible bus name.
    pub name: String,
}

/// Borrowed input bus copied into the next sandbox block without allocation.
#[derive(Clone, Copy)]
pub struct SandboxInputBus<'a> {
    /// Direction-local bus index.
    pub index: u32,
    /// Number of channels, one or two.
    pub channels: u32,
    /// First channel samples, or `None` for a disconnected input.
    pub left: Option<&'a [f32]>,
    /// Second channel samples, or `None` for mono/disconnected input.
    pub right: Option<&'a [f32]>,
}

/// Borrowed output bus read from the previous fixed-latency sandbox block.
pub struct SandboxOutputBus<'a> {
    /// Direction-local bus index.
    pub index: u32,
    /// Number of channels, one or two.
    pub channels: u32,
    /// First channel destination.
    pub left: &'a mut [f32],
    /// Second channel destination; it must be empty for mono.
    pub right: &'a mut [f32],
}

/// Result of one multi-bus sandbox transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxBusBlock {
    /// Number of frames written to `outputs`, taken from the preceding call.
    pub output_frames: usize,
    /// Whether those frames came from a healthy child output.
    pub ready: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SandboxBlockStatus {
    Ready,
    Priming,
    Failed,
}

/// Result of a checked non-RT sandbox block transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxOfflineBlockOutcome {
    /// The preceding child block was copied into the output buses.
    Ready(SandboxBusBlock),
    /// The offline sequence is still inside the reset/rebase latency prefix.
    Priming(SandboxBusBlock),
}

/// An offline sandbox block failed validation, health checks, or its bounded wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxOfflineBlockError {
    output_frames: usize,
}

/// Engine-owned bus buffer that can cross the sandbox boundary from `&self`.
///
/// A compiled graph is shared immutably with the audio callback, so it cannot
/// lend `&mut [f32]` without interior mutability. These atomic channels are
/// allocated once and then only stored and loaded, so passing them to
/// [`SandboxGainChain::process_bus_buffers_rt_block`] neither allocates nor locks.
pub struct SandboxBusBuffer {
    index: u32,
    channels: u32,
    left: Vec<AtomicU32>,
    right: Vec<AtomicU32>,
}

impl SandboxBusBuffer {
    /// Allocates a silent buffer for bus `index` with `channels` (1 or 2).
    ///
    /// A mono buffer has an empty right channel.
    pub fn new(index: u32, channels: u32, frames: usize) -> Self {
        let channel = || (0..frames).map(|_| AtomicU32::new(0)).collect::<Vec<_>>();
        Self {
            index,
            channels,
            left: channel(),
            right: if channels == 2 { channel() } else { Vec::new() },
        }
    }

    /// Direction-local bus index.
    pub const fn index(&self) -> u32 {
        self.index
    }

    /// Number of channels, one or two.
    pub const fn channels(&self) -> u32 {
        self.channels
    }

    /// Capacity in frames.
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    /// First channel samples as `f32` bits.
    pub fn left(&self) -> &[AtomicU32] {
        &self.left
    }

    /// Second channel samples as `f32` bits; empty for mono.
    pub fn right(&self) -> &[AtomicU32] {
        &self.right
    }
}

/// Input buses as seen by the shared validation and publication code.
trait BusSources {
    fn count(&self) -> usize;
    fn index(&self, bus: usize) -> u32;
    fn channels(&self, bus: usize) -> u32;
    fn valid(&self, bus: usize, frames: usize) -> bool;
    fn left(&self, bus: usize, frame: usize) -> f32;
    fn right(&self, bus: usize, frame: usize) -> f32;
}

/// Output buses as seen by the shared validation and read code.
trait BusSinks {
    fn count(&self) -> usize;
    fn index(&self, bus: usize) -> u32;
    fn channels(&self, bus: usize) -> u32;
    fn valid(&self, bus: usize, block_frames: usize) -> bool;
    fn set_left(&mut self, bus: usize, frame: usize, value: f32);
    fn set_right(&mut self, bus: usize, frame: usize, value: f32);
    fn zero(&mut self, frames: usize);
}

impl BusSources for [SandboxInputBus<'_>] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, frames: usize) -> bool {
        let bus = &self[bus];
        valid_bus_buffer(bus.index, bus.channels, bus.left, bus.right, frames)
    }
    fn left(&self, bus: usize, frame: usize) -> f32 {
        self[bus].left.map_or(0.0, |samples| samples[frame])
    }
    fn right(&self, bus: usize, frame: usize) -> f32 {
        self[bus].right.map_or(0.0, |samples| samples[frame])
    }
}

impl BusSinks for [SandboxOutputBus<'_>] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, block_frames: usize) -> bool {
        let bus = &self[bus];
        (bus.channels == 1 || bus.channels == 2)
            && bus.left.len() >= block_frames
            && (bus.channels != 2 || bus.right.len() >= block_frames)
            && (bus.channels != 1 || bus.right.is_empty())
    }
    fn set_left(&mut self, bus: usize, frame: usize, value: f32) {
        self[bus].left[frame] = value;
    }
    fn set_right(&mut self, bus: usize, frame: usize, value: f32) {
        self[bus].right[frame] = value;
    }
    fn zero(&mut self, frames: usize) {
        zero_sandbox_outputs(self, frames);
    }
}

impl BusSources for [SandboxBusBuffer] {
    fn count(&self) -> usize {
        self.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self[bus].channels
    }
    fn valid(&self, bus: usize, frames: usize) -> bool {
        let bus = &self[bus];
        (bus.channels == 1 || bus.channels == 2)
            && bus.left.len() >= frames
            && (bus.channels != 2 || bus.right.len() >= frames)
            && (bus.channels != 1 || bus.right.is_empty())
    }
    fn left(&self, bus: usize, frame: usize) -> f32 {
        f32::from_bits(self[bus].left[frame].load(Ordering::Relaxed))
    }
    fn right(&self, bus: usize, frame: usize) -> f32 {
        self[bus]
            .right
            .get(frame)
            .map_or(0.0, |sample| f32::from_bits(sample.load(Ordering::Relaxed)))
    }
}

/// Mutable view used to write into shared atomic output buffers.
struct AtomicSinks<'a>(&'a [SandboxBusBuffer]);

impl BusSinks for AtomicSinks<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn index(&self, bus: usize) -> u32 {
        self.0[bus].index
    }
    fn channels(&self, bus: usize) -> u32 {
        self.0[bus].channels
    }
    fn valid(&self, bus: usize, block_frames: usize) -> bool {
        <[SandboxBusBuffer] as BusSources>::valid(self.0, bus, block_frames)
    }
    fn set_left(&mut self, bus: usize, frame: usize, value: f32) {
        self.0[bus].left[frame].store(value.to_bits(), Ordering::Relaxed);
    }
    fn set_right(&mut self, bus: usize, frame: usize, value: f32) {
        if let Some(sample) = self.0[bus].right.get(frame) {
            sample.store(value.to_bits(), Ordering::Relaxed);
        }
    }
    fn zero(&mut self, frames: usize) {
        for bus in self.0 {
            for sample in bus.left.iter().take(frames) {
                sample.store(0, Ordering::Relaxed);
            }
            for sample in bus.right.iter().take(frames) {
                sample.store(0, Ordering::Relaxed);
            }
        }
    }
}

fn valid_bus_buffer(
    _index: u32,
    channels: u32,
    left: Option<&[f32]>,
    right: Option<&[f32]>,
    frames: usize,
) -> bool {
    if channels != 1 && channels != 2 {
        return false;
    }
    if left.is_some_and(|samples| samples.len() < frames)
        || right.is_some_and(|samples| samples.len() < frames)
    {
        return false;
    }
    if left.is_none() && right.is_none() {
        return true;
    }
    (channels == 1 && left.is_some() && right.is_none())
        || (channels == 2 && left.is_some() && right.is_some())
}

fn zero_sandbox_outputs(outputs: &mut [SandboxOutputBus<'_>], frames: usize) {
    for bus in outputs {
        for sample in bus.left.iter_mut().take(frames) {
            *sample = 0.0;
        }
        for sample in bus.right.iter_mut().take(frames) {
            *sample = 0.0;
        }
    }
}

/// Kind of a parameter event emitted by a native plug-in editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SandboxEditorEventKind {
    /// The user began a parameter gesture.
    BeginEdit = 1,
    /// The user moved a parameter control.
    PerformEdit = 2,
    /// The user ended a parameter gesture.
    EndEdit = 3,
    /// The native editor window was closed by its title-bar close action.
    WindowClosed = 4,
    /// A parameter gesture synthesized for one bare value callback began.
    SyntheticBeginEdit = 5,
    /// A parameter gesture synthesized for one bare value callback changed.
    SyntheticPerformEdit = 6,
    /// A parameter gesture synthesized for one bare value callback ended.
    SyntheticEndEdit = 7,
    /// Vendor state notification without a host-observed user input gesture.
    ExternalState = 8,
}

impl SandboxEditorEventKind {
    fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::BeginEdit),
            2 => Some(Self::PerformEdit),
            3 => Some(Self::EndEdit),
            4 => Some(Self::WindowClosed),
            5 => Some(Self::SyntheticBeginEdit),
            6 => Some(Self::SyntheticPerformEdit),
            7 => Some(Self::SyntheticEndEdit),
            8 => Some(Self::ExternalState),
            _ => None,
        }
    }

    fn is_perform(self) -> bool {
        matches!(self, Self::PerformEdit | Self::SyntheticPerformEdit)
    }

    /// Returns whether the callback phase belongs to a synthesized bare-value gesture.
    pub const fn is_synthetic(self) -> bool {
        matches!(
            self,
            Self::SyntheticBeginEdit | Self::SyntheticPerformEdit | Self::SyntheticEndEdit
        )
    }
}

/// One bounded event emitted by a child-owned native editor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SandboxEditorEvent {
    /// Event kind.
    pub kind: SandboxEditorEventKind,
    /// Plug-in parameter identifier in the backend's native numeric domain.
    pub parameter_id: u32,
    /// Parameter value in the backend's native domain: normalized for VST3
    /// controller callbacks and display/plain for AUv2 callbacks.
    pub value: f64,
    /// Gesture identifier shared by Begin/Perform/End events.
    pub gesture_id: u64,
}

/// Result of draining the fixed-capacity native editor event ring.
#[derive(Clone, Debug, PartialEq)]
pub struct SandboxEditorEventBatch {
    /// Events in producer order.
    pub events: Vec<SandboxEditorEvent>,
    /// Number of events overwritten before the host drained them.
    pub dropped: u64,
    /// Published event sequence included in this batch. Consumers acknowledge
    /// it only after applying or rolling back every event through CommandBus.
    pub publication_sequence: u64,
    /// A malformed or dropped event left native state uncertain.
    pub capture_uncertain: bool,
}

/// Identifies a stable native-editor state boundary for an external-state capture.
///
/// A token requires drained, acknowledged user events and no active user
/// gesture. Later protected events or host restores invalidate it. Vendor-only
/// notifications can continue while the authoritative blob is sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxEditorCaptureToken {
    event_sequence: u64,
    read_sequence: u64,
    restore_revision: u64,
    uncertainty_revision: u64,
    authoritative_capture_required: bool,
    protected_sequence: u64,
    vendor_sequence: u64,
}

impl SandboxEditorCaptureToken {
    /// Whether this boundary needs an authoritative full-state commit before
    /// editor uncertainty can be cleared.
    pub const fn requires_authoritative_commit(self) -> bool {
        self.authoritative_capture_required
    }
}

#[derive(Default)]
struct SandboxEditorGestureState {
    active: HashSet<u64>,
    uncertain: bool,
    authoritative_capture_required: bool,
    consumer_pending: bool,
    captured_vendor_sequence: u64,
    close_boundary_pending: bool,
    consumer_attached: bool,
}

struct SandboxEditorRestoreGuard<'a> {
    active_restores: &'a AtomicUsize,
    restore_revision: &'a AtomicU64,
}

impl Drop for SandboxEditorRestoreGuard<'_> {
    fn drop(&mut self) {
        self.restore_revision.fetch_add(1, Ordering::AcqRel);
        self.active_restores.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Parameter metadata exposed from a plugin instance.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
pub struct SandboxParameterInfo {
    /// Numeric parameter ID.
    pub id: u32,
    /// Human-readable name.
    pub name: String,
    /// Step count (0 for continuous).
    pub step_count: i32,
    /// Default normalized value.
    pub default_value: f64,
    /// Default plain/display value.
    #[serde(default)]
    pub default_plain: f64,
    /// Parameter unit.
    pub unit: String,
    /// Minimum plain value.
    pub min_plain: f64,
    /// Maximum plain value.
    pub max_plain: f64,
}

#[derive(serde::Deserialize, serde::Serialize, Clone, Debug)]
struct ReadyMessage {
    latency: u32,
    parameters: Vec<SandboxParameterInfo>,
    #[serde(default)]
    bus_inputs: Vec<SandboxBusDescriptor>,
    #[serde(default)]
    bus_outputs: Vec<SandboxBusDescriptor>,
    /// Whether the hosted plug-in has somewhere to put note events.
    ///
    /// Reported by the child from the plug-in's own bus counts or component
    /// type, so the host routes MIDI by what the instance accepts rather than
    /// by what a scan once said. Older tenants omit it and route no MIDI.
    #[serde(default)]
    accepts_midi: bool,
    /// Whether the plug-in generates audio instead of processing an input.
    ///
    /// Reported from the instance's own audio input bus count or component
    /// type. An effect that merely listens to MIDI controllers is not an
    /// instrument, so this is deliberately narrower than `accepts_midi`.
    #[serde(default)]
    is_instrument: bool,
    /// Whether the child confirmed its requested non-realtime rendering mode.
    #[serde(default)]
    offline_rendering_enabled: Option<bool>,
}

/// Wait-free host-side bridge for one stereo sandbox tenant.
pub struct SandboxGainChain {
    latency_samples: u32,
    block_frames: usize,
    transport: SandboxTransport,
    child: Mutex<Option<Child>>,
    host_executable: Option<PathBuf>,
    cross_process: bool,
    reset_requires_control_thread: bool,
    monitor: Mutex<SandboxHealthMonitor>,
    input_sequence: AtomicU64,
    output_sequence: AtomicU64,
    offline_render_base: AtomicU64,
    last_block_frames: AtomicUsize,
    last_block_valid: std::sync::atomic::AtomicBool,
    editor_read_sequence: AtomicU64,
    editor_gesture_state: Mutex<SandboxEditorGestureState>,
    editor_restore_revision: AtomicU64,
    /// Persisted state this child reflects: `Some(None)` for the plug-in's
    /// default, `Some(Some(hash))` for a stored blob, `None` when unknown.
    reflected_state: Mutex<Option<Option<String>>>,
    /// Whether the plug-in's own window was ever opened for this child, the
    /// only way its state can drift from the blob it was restored from.
    editor_opened: std::sync::atomic::AtomicBool,
    editor_uncertainty_revision: AtomicU64,
    active_editor_restores: AtomicUsize,
    last_event_offset: AtomicU32,
    last_event_id: AtomicU32,
    underruns: AtomicU64,
    local_delay_cursor: AtomicUsize,
    local_delay_left: [AtomicU32; MAX_SANDBOX_LATENCY_SAMPLES],
    local_delay_right: [AtomicU32; MAX_SANDBOX_LATENCY_SAMPLES],
    input_block: [AtomicU32; BLOCK_SAMPLES],
    output_block: [AtomicU32; BLOCK_SAMPLES],
    plugin_parameters: Vec<SandboxParameterInfo>,
    bus_inputs: Vec<SandboxBusDescriptor>,
    bus_outputs: Vec<SandboxBusDescriptor>,
    accepts_midi: bool,
    is_instrument: bool,
    offline_rendering_enabled: Option<bool>,
    control_tx: Mutex<Option<std::sync::mpsc::SyncSender<String>>>,
    control_rx: Mutex<Option<std::sync::mpsc::Receiver<String>>>,
    control_request_lock: Mutex<()>,
}

fn read_ready_with_timeout(
    mut child: Child,
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    timeout: Duration,
) -> Result<(Child, Option<ChildStdin>, BufReader<ChildStdout>, String), SandboxError> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let result = read_limited_line(&mut reader, MAX_READY_LINE_BYTES)
            .and_then(|line| {
                line.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "sandbox ready message missing",
                    )
                })
            })
            .map(|line| (reader, line));
        let _ = sender.send(result);
    });
    let (reader, line) = match receiver.recv_timeout(timeout) {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => match wait_for_child_exit(&mut child, SANDBOX_STARTUP_EXIT_GRACE) {
            Ok(Some(status)) => {
                return Err(SandboxError::SharedMemory(format!(
                    "sandbox exited before ready ({}): {error}",
                    describe_exit_status(status)
                )));
            }
            Ok(None) => {
                let _ = child.kill();
                let status = child.wait().ok();
                return Err(SandboxError::SharedMemory(format!(
                    "sandbox closed stdout before ready but remained alive beyond the {} ms exit grace; forced termination ({})",
                    SANDBOX_STARTUP_EXIT_GRACE.as_millis(),
                    status
                        .map(describe_exit_status)
                        .unwrap_or_else(|| "exit status unavailable".to_owned())
                )));
            }
            Err(wait_error) => {
                let _ = child.kill();
                let status = child.wait().ok();
                return Err(SandboxError::SharedMemory(format!(
                    "sandbox closed stdout before ready; could not inspect child exit ({wait_error}); forced termination ({})",
                    status
                        .map(describe_exit_status)
                        .unwrap_or_else(|| "exit status unavailable".to_owned())
                )));
            }
        },
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SandboxError::SharedMemory(
                "sandbox startup timed out".to_owned(),
            ));
        }
    };
    if line.is_empty() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SandboxError::Unhealthy);
    }
    Ok((child, stdin, reader, line))
}

fn wait_for_child_exit(
    child: &mut Child,
    grace: Duration,
) -> io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(5).min(remaining));
    }
}

fn describe_exit_status(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map(|code| format!("exit code {code}"))
        .unwrap_or_else(|| format!("signal termination ({status:?})"))
}

const SANDBOX_CONTROL_TIMEOUT: Duration = Duration::from_millis(750);
/// Grace allowed for a child to finish after closing its startup protocol pipe.
const SANDBOX_STARTUP_EXIT_GRACE: Duration = Duration::from_millis(500);
/// Restoring a sample-player state reloads its instrument (Kontakt reads the
/// .nki and its sample headers synchronously), which takes tens of seconds for
/// large libraries.
const SANDBOX_STATE_TIMEOUT: Duration = Duration::from_secs(90);
/// VST3 reset must wait for the processing worker to quiesce before cycling
/// component activation on the child control thread.
const SANDBOX_VST3_RESET_TIMEOUT: Duration = Duration::from_secs(100);
/// Native editor commands run on the child's main thread, which vendor UI
/// toolkits (Qt, JUCE, NI's GUI) can occupy for seconds: Kontakt 8 needs well
/// over a second to create its view and blocks while loading an instrument.
/// Timing out kills the child, so the bound must cover those stalls.
const SANDBOX_EDITOR_TIMEOUT: Duration = SANDBOX_HANG_DEADLINE;
const MAX_CONTROL_LINE_BYTES: usize = 16 * 1024;
const MAX_READY_LINE_BYTES: usize = 4 * 1024 * 1024;

fn sandbox_diagnostics_requested(value: Option<&str>) -> bool {
    value == Some("1")
}

fn sandbox_diagnostics_enabled() -> bool {
    *SANDBOX_DIAGNOSTICS_ENABLED.get_or_init(|| {
        sandbox_diagnostics_requested(std::env::var("FLOAT_SANDBOX_DIAGNOSTICS").ok().as_deref())
    })
}

fn next_sandbox_diagnostic_id() -> u64 {
    NEXT_SANDBOX_DIAGNOSTIC_ID.fetch_add(1, Ordering::Relaxed)
}

fn diagnostic_epoch_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn sandbox_error_diagnostic_category(
    error: &SandboxError,
    command_elapsed: Duration,
) -> &'static str {
    match error {
        SandboxError::Io(_) => "io_error",
        SandboxError::Unhealthy if command_elapsed >= SANDBOX_STATE_TIMEOUT => "timeout",
        SandboxError::Unhealthy => "unavailable",
        SandboxError::SharedMemory(_) | SandboxError::UnknownParameter(_) => "sandbox_error",
    }
}

fn plugin_state_response_category(response: &str) -> &'static str {
    if response == "ok" {
        "ok"
    } else {
        "plugin_error"
    }
}

const fn plugin_health_diagnostic_category(health: PluginHealth) -> &'static str {
    match health {
        PluginHealth::Available => "available",
        PluginHealth::BypassedUnhealthy => "bypassed_unhealthy",
        PluginHealth::Crashed => "crashed",
        PluginHealth::Unavailable => "unavailable",
        PluginHealth::IntentionallyClosed => "intentionally_closed",
    }
}

struct StateSaveDiagnostic {
    event_id: u64,
    started_at: Instant,
    started_epoch_ms: u128,
    pid: Option<u32>,
    heartbeat: u64,
    underruns: u64,
    health: &'static str,
}

fn read_limited_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Option<String>> {
    let mut bytes = Vec::with_capacity(256);
    let count = reader
        .by_ref()
        .take((limit as u64).saturating_add(1))
        .read_until(b'\n', &mut bytes)?;
    if count == 0 {
        return Ok(None);
    }
    if count > limit || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sandbox control response exceeds bound",
        ));
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    read_limited_line(reader, MAX_CONTROL_LINE_BYTES)
}

fn control_broker(
    mut stdin: ChildStdin,
    mut stdout: BufReader<ChildStdout>,
    requests: std::sync::mpsc::Receiver<String>,
    responses: std::sync::mpsc::SyncSender<String>,
) {
    while let Ok(command) = requests.recv() {
        if stdin.write_all(command.as_bytes()).is_err() || stdin.flush().is_err() {
            break;
        }
        let response = match read_bounded_line(&mut stdout) {
            Ok(Some(response)) if !response.is_empty() => response,
            _ => break,
        };
        if responses.send(response.trim().to_owned()).is_err() {
            break;
        }
    }
}

impl SandboxGainChain {
    /// Like [`Self::new`], preparing the gain tenant with explicit options.
    ///
    /// The in-process fallback keeps the default block size, so callers that
    /// depend on `block_frames` must read it back from the returned chain.
    pub fn new_with_options(latency_samples: u32, options: SandboxPrepareOptions) -> Self {
        if let Some(path) = discover_host_binary()
            && let Ok(chain) = Self::spawn_with_options(path, latency_samples, options)
        {
            return chain;
        }
        Self::local_fallback(latency_samples)
    }

    /// Creates an active sandbox gain tenant by discovering `float-plugin-host`.
    pub fn new(latency_samples: u32) -> Self {
        if let Some(path) = discover_host_binary()
            && let Ok(chain) = Self::spawn(path, latency_samples)
        {
            return chain;
        }
        Self::local_fallback(latency_samples)
    }

    /// Creates an SDK-backed VST3 tenant for any bundle, optionally selecting a class.
    ///
    /// `class_id` is a scanned 32-hex-digit Audio Module Class id. Passing
    /// `None` loads the bundle's first class, which is only unambiguous for
    /// single-class bundles.
    pub fn new_vst3(
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_vst3(path, bundle, class_id)
    }

    /// Creates an SDK-backed VST3 tenant using the discovered host and project
    /// preparation settings.
    pub fn new_vst3_with_options(
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_vst3_with_options(path, bundle, class_id, options)
    }

    /// Creates an AU tenant for the given stable AudioComponent id.
    pub fn new_au(component_id: &str) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_au(path, component_id)
    }

    /// Creates an AUv2 tenant using the discovered host and project
    /// preparation settings.
    pub fn new_au_with_options(
        component_id: &str,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_au_with_options(path, component_id, options)
    }

    /// Creates an active sandbox gain tenant using an explicit child binary.
    pub fn spawn(executable: impl AsRef<Path>, latency_samples: u32) -> Result<Self, SandboxError> {
        Self::spawn_with_options(
            executable,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates the deterministic gain tenant with an explicit preparation block size.
    pub fn spawn_with_options(
        executable: impl AsRef<Path>,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            DETERMINISTIC_GAIN_TENANT,
            latency_samples,
            options,
        )
    }

    /// Creates an active sandbox tenant with an explicit test tenant id.
    pub fn spawn_tenant(
        executable: impl AsRef<Path>,
        tenant: &str,
        latency_samples: u32,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            tenant,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates an active sandbox tenant with explicit preparation settings.
    pub fn spawn_tenant_with_options(
        executable: impl AsRef<Path>,
        tenant: &str,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        let options = options.validated()?;
        let transport = SandboxTransport::create(latency_samples)?;
        let mut child = sandbox_command(executable.as_ref())
            .arg("--tenant")
            .arg(tenant)
            .arg("--audio-shm")
            .arg(transport.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, reader, line) =
            read_ready_with_timeout(child, stdin, stdout, options.startup_timeout)?;
        let ready = parse_ready_json(&line).ok_or(SandboxError::Unhealthy)?;
        Ok(Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(reader),
            false,
        )
        .with_host_executable(executable.as_ref()))
    }

    /// Creates the deterministic multi-bus tenant by discovering the host.
    ///
    /// Unlike [`Self::new`], this constructor never falls back to a local
    /// single-bus implementation because that would hide routing failures.
    pub fn new_multibus_test(options: SandboxPrepareOptions) -> Result<Self, SandboxError> {
        let path = discover_host_binary().ok_or(SandboxError::Unhealthy)?;
        Self::spawn_multibus_test_with_options(path, 0, options)
    }

    /// Creates the deterministic multi-bus tenant with an explicit host binary.
    pub fn spawn_multibus_test(
        executable: impl AsRef<Path>,
        latency_samples: u32,
    ) -> Result<Self, SandboxError> {
        Self::spawn_multibus_test_with_options(
            executable,
            latency_samples,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates the deterministic multi-bus tenant with explicit preparation settings.
    pub fn spawn_multibus_test_with_options(
        executable: impl AsRef<Path>,
        latency_samples: u32,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        Self::spawn_tenant_with_options(
            executable,
            DETERMINISTIC_MULTIBUS_TENANT,
            latency_samples,
            options,
        )
    }

    /// Creates an active SDK-backed VST3 tenant using an explicit child binary and bundle path.
    pub fn spawn_vst3(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
    ) -> Result<Self, SandboxError> {
        Self::spawn_vst3_with_options(
            executable,
            bundle,
            class_id,
            SandboxPrepareOptions::default(),
        )
    }

    /// Creates an SDK-backed VST3 tenant with explicit preparation settings.
    pub fn spawn_vst3_with_options(
        executable: impl AsRef<Path>,
        bundle: impl AsRef<Path>,
        class_id: Option<&str>,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        let options = options.validated()?;
        let transport = SandboxTransport::create(0)?;
        let mut command = sandbox_command(executable.as_ref());
        command
            .arg("--tenant")
            .arg(VST3_TENANT)
            .arg("--audio-shm")
            .arg(transport.path())
            .arg("--vst3-bundle")
            .arg(bundle.as_ref());
        command
            .arg("--sample-rate")
            .arg(options.sample_rate.to_string())
            .arg("--max-block")
            .arg(options.max_block_frames.to_string())
            .arg("--vst3-process-mode")
            .arg(options.vst3_process_mode.as_str());
        if let Some(class_id) = class_id {
            command.arg("--vst3-class").arg(class_id);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, _reader, line) =
            read_ready_with_timeout(child, stdin, stdout, options.startup_timeout)?;
        let ready = parse_ready_json(&line).ok_or(SandboxError::Unhealthy)?;
        let is_clamped = ready.latency > MAX_SANDBOX_LATENCY_SAMPLES as u32;
        transport.child_delay_samples().store(
            ready.latency.min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
            Ordering::Release,
        );
        transport
            .latency_clamped()
            .store(if is_clamped { 1 } else { 0 }, Ordering::Release);
        transport
            .raw_latency_samples()
            .store(ready.latency, Ordering::Release);
        Ok(Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(_reader),
            true,
        )
        .with_host_executable(executable.as_ref()))
    }

    /// Creates an active AU tenant using an explicit child binary and component id.
    pub fn spawn_au(
        executable: impl AsRef<Path>,
        component_id: &str,
    ) -> Result<Self, SandboxError> {
        Self::spawn_au_with_options(executable, component_id, SandboxPrepareOptions::default())
    }

    /// Creates an AUv2 tenant with explicit preparation settings.
    pub fn spawn_au_with_options(
        executable: impl AsRef<Path>,
        component_id: &str,
        options: SandboxPrepareOptions,
    ) -> Result<Self, SandboxError> {
        let options = options.validated()?;
        let transport = SandboxTransport::create(0)?;
        let mut command = sandbox_command(executable.as_ref());
        command
            .arg("--tenant")
            .arg(AU_TENANT)
            .arg("--audio-shm")
            .arg(transport.path())
            .arg("--au-id")
            .arg(component_id)
            .arg("--sample-rate")
            .arg(options.sample_rate.to_string())
            .arg("--max-block")
            .arg(options.max_block_frames.to_string())
            .arg("--offline-rendering")
            .arg(options.offline_rendering.to_string());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        contain_child(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(SandboxError::Unhealthy)?;
        let (child, stdin, reader, line) =
            read_ready_with_timeout(child, stdin, stdout, options.startup_timeout)?;
        let ready = parse_ready_json(&line).ok_or(SandboxError::Unhealthy)?;
        Ok(Self::from_transport(
            transport,
            ready,
            options.max_block_frames,
            Some(child),
            stdin,
            Some(reader),
            false,
        )
        .with_host_executable(executable.as_ref()))
    }

    fn with_host_executable(mut self, executable: &Path) -> Self {
        self.host_executable =
            Some(std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_owned()));
        self
    }

    /// Returns the native editor's owning child and executable on the non-RT control side.
    /// Local fallback processors have no owning child. Never call this from an audio callback.
    pub fn editor_process(&self) -> Option<(u32, PathBuf)> {
        let executable = self.host_executable.as_ref()?;
        let child = self.child.lock().ok()?;
        Some((child.as_ref()?.id(), executable.clone()))
    }

    /// Captures only this child's visible plug-in content on the non-RT control side.
    /// Returns PNG bytes and their pixel dimensions. Unsupported platforms fail closed.
    pub fn editor_snapshot(&self) -> Result<(Vec<u8>, u32, u32), SandboxError> {
        let path = std::env::temp_dir().join(format!("float-editor-{}.png", uuid::Uuid::new_v4()));
        let result = (|| {
            let response = self.send_command_and_wait_timeout(
                &format!("editor_snapshot {}\n", path.display()),
                SANDBOX_EDITOR_TIMEOUT,
            )?;
            let mut parts = response.split_whitespace();
            if parts.next() != Some("ok") {
                return Err(SandboxError::Unhealthy);
            }
            let width = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|n| *n > 0 && *n <= 1280)
                .ok_or(SandboxError::Unhealthy)?;
            let height = parts
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|n| *n > 0 && *n <= 1280)
                .ok_or(SandboxError::Unhealthy)?;
            let mut png = Vec::new();
            File::open(&path)?
                .take(512 * 1024 + 1)
                .read_to_end(&mut png)?;
            if png.len() > 512 * 1024
                || png.len() < 33
                || !png.starts_with(b"\x89PNG\r\n\x1a\n")
                || &png[12..16] != b"IHDR"
                || u32::from_be_bytes(
                    png[16..20]
                        .try_into()
                        .map_err(|_| SandboxError::Unhealthy)?,
                ) != width
                || u32::from_be_bytes(
                    png[20..24]
                        .try_into()
                        .map_err(|_| SandboxError::Unhealthy)?,
                ) != height
            {
                return Err(SandboxError::Unhealthy);
            }
            Ok((png, width, height))
        })();
        let _ = std::fs::remove_file(path);
        result
    }

    /// Sends one bounded, content-local input through the child's native event dispatch.
    /// Existing native gesture publication remains responsible for CommandBus edits.
    pub fn editor_input(&self, input: &PluginEditorInput) -> Result<(), SandboxError> {
        if !input.is_valid() {
            return Err(SandboxError::Unhealthy);
        }
        let args = serde_json::to_string(input).map_err(|_| SandboxError::Unhealthy)?;
        let response = self.send_command_and_wait_timeout(
            &format!("editor_input {args}\n"),
            SANDBOX_EDITOR_TIMEOUT,
        )?;
        if response == "ok" {
            Ok(())
        } else {
            Err(SandboxError::Unhealthy)
        }
    }

    /// Creates the legacy deterministic fallback used only when no child binary is available.
    pub fn local_fallback(latency_samples: u32) -> Self {
        let transport = SandboxTransport::anonymous(latency_samples)
            .expect("anonymous sandbox transport must be creatable");
        Self::from_transport(
            transport,
            ReadyMessage {
                latency: latency_samples,
                parameters: Vec::new(),
                bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                accepts_midi: false,
                is_instrument: false,
                offline_rendering_enabled: None,
            },
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            None,
            None,
            None,
            false,
        )
    }

    fn from_transport(
        transport: SandboxTransport,
        ready: ReadyMessage,
        block_frames: usize,
        child: Option<Child>,
        stdin: Option<ChildStdin>,
        stdout: Option<BufReader<ChildStdout>>,
        reset_requires_control_thread: bool,
    ) -> Self {
        transport.initialize_bus_descriptors(&ready.bus_inputs, &ready.bus_outputs);
        let cross_process = child.is_some();
        let (control_tx, control_rx) = match (stdin, stdout) {
            (Some(stdin), Some(stdout)) => {
                let (request_tx, request_rx) = std::sync::mpsc::sync_channel(1);
                let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
                std::thread::spawn(move || control_broker(stdin, stdout, request_rx, response_tx));
                (Some(request_tx), Some(response_rx))
            }
            _ => (None, None),
        };
        Self {
            latency_samples: ready.latency.min(MAX_SANDBOX_LATENCY_SAMPLES as u32)
                + SANDBOX_TRANSPORT_LATENCY_BLOCKS * block_frames as u32,
            block_frames,
            transport,
            child: Mutex::new(child),
            host_executable: None,
            cross_process,
            reset_requires_control_thread,
            monitor: Mutex::new(SandboxHealthMonitor::new()),
            input_sequence: AtomicU64::new(0),
            output_sequence: AtomicU64::new(0),
            offline_render_base: AtomicU64::new(0),
            last_block_frames: AtomicUsize::new(0),
            last_block_valid: std::sync::atomic::AtomicBool::new(false),
            editor_read_sequence: AtomicU64::new(0),
            editor_gesture_state: Mutex::new(SandboxEditorGestureState::default()),
            editor_restore_revision: AtomicU64::new(0),
            reflected_state: Mutex::new(None),
            editor_opened: std::sync::atomic::AtomicBool::new(false),
            editor_uncertainty_revision: AtomicU64::new(0),
            active_editor_restores: AtomicUsize::new(0),
            last_event_offset: AtomicU32::new(u32::MAX),
            last_event_id: AtomicU32::new(u32::MAX),
            underruns: AtomicU64::new(0),
            local_delay_cursor: AtomicUsize::new(0),
            local_delay_left: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            local_delay_right: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            input_block: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            output_block: std::array::from_fn(|_| AtomicU32::new(0.0_f32.to_bits())),
            plugin_parameters: ready.parameters,
            bus_inputs: ready.bus_inputs,
            bus_outputs: ready.bus_outputs,
            accepts_midi: ready.accepts_midi,
            is_instrument: ready.is_instrument,
            offline_rendering_enabled: ready.offline_rendering_enabled,
            control_tx: Mutex::new(control_tx),
            control_rx: Mutex::new(control_rx),
            control_request_lock: Mutex::new(()),
        }
    }

    /// Returns the parameters supported by the child process plug-in.
    pub fn plugin_parameters(&self) -> &[SandboxParameterInfo] {
        &self.plugin_parameters
    }

    /// Returns whether the child confirmed the requested offline render mode.
    ///
    /// `None` means the child was not asked to use offline mode or predates
    /// this readiness field. `Some(false)` identifies an explicit realtime
    /// fallback by a backend that does not support offline rendering.
    pub fn offline_rendering_enabled(&self) -> Option<bool> {
        self.offline_rendering_enabled
    }

    /// Returns the fixed input and sidechain bus layout reported by the child.
    pub fn input_bus_descriptors(&self) -> &[SandboxBusDescriptor] {
        &self.bus_inputs
    }

    /// Returns the fixed output and auxiliary bus layout reported by the child.
    pub fn output_bus_descriptors(&self) -> &[SandboxBusDescriptor] {
        &self.bus_outputs
    }

    /// Whether the hosted plug-in consumes note and controller events.
    ///
    /// Queueing MIDI for a plug-in that has nowhere to put it is wasted work,
    /// and treating every sandbox tenant as MIDI-capable made a MIDI track with
    /// a plain audio effect lose its preview tone.
    pub const fn accepts_midi(&self) -> bool {
        self.accepts_midi
    }

    /// Whether the hosted plug-in generates audio from note events.
    ///
    /// A track whose chain holds one of these must stop rendering its built-in
    /// MIDI preview tone: the instrument is the sound source.
    pub const fn is_instrument(&self) -> bool {
        self.is_instrument
    }

    /// Records which persisted state the child now reflects: the blob it was
    /// restored from, or the blob a capture of it was stored as.
    pub fn set_reflected_state(&self, hash: Option<String>) {
        if let Ok(mut reflected) = self.reflected_state.lock() {
            *reflected = Some(hash);
        }
    }

    /// Whether the plug-in's own window was opened for this child.
    pub fn editor_was_opened(&self) -> bool {
        self.editor_opened.load(Ordering::Acquire)
    }

    /// Persisted state the child reflects, or `None` when the host never
    /// recorded one (for example a chain built outside the graph compiler).
    pub fn reflected_state(&self) -> Option<Option<String>> {
        self.reflected_state
            .lock()
            .ok()
            .and_then(|reflected| reflected.clone())
    }

    /// File-read and CPU counters of the child process, where the platform
    /// reports them. In-process test chains have no child and return `None`.
    pub fn process_activity(&self) -> Option<process_activity::ProcessActivity> {
        let child = self.child.lock().ok()?;
        process_activity::sample(child.as_ref()?)
    }

    /// Returns the maximum block size negotiated during preparation.
    pub const fn block_frames(&self) -> usize {
        self.block_frames
    }

    fn send_command_and_wait(&self, cmd: &str) -> Result<String, SandboxError> {
        self.send_command_and_wait_timeout(cmd, SANDBOX_CONTROL_TIMEOUT)
    }

    fn send_command_and_wait_timeout(
        &self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<String, SandboxError> {
        let _request_guard = self
            .control_request_lock
            .lock()
            .map_err(|_| SandboxError::SharedMemory("control lock poisoned".to_owned()))?;
        let tx = self
            .control_tx
            .lock()
            .map_err(|_| SandboxError::SharedMemory("control sender lock poisoned".to_owned()))?
            .as_ref()
            .cloned()
            .ok_or(SandboxError::Unhealthy)?;
        tx.try_send(cmd.to_owned())
            .map_err(|_| SandboxError::Unhealthy)?;
        let response = self
            .control_rx
            .lock()
            .map_err(|_| SandboxError::SharedMemory("control receiver lock poisoned".to_owned()))?
            .as_ref()
            .ok_or(SandboxError::Unhealthy)?
            .recv_timeout(timeout)
            .map_err(|_| {
                self.transport
                    .health()
                    .store(HEALTH_CRASHED, Ordering::Release);
                if let Ok(mut child) = self.child.lock()
                    && let Some(child) = child.as_mut()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                SandboxError::Unhealthy
            })?;
        Ok(response)
    }

    fn begin_state_save_diagnostic(&self) -> Option<StateSaveDiagnostic> {
        if !sandbox_diagnostics_enabled() {
            return None;
        }
        let diagnostic = StateSaveDiagnostic {
            event_id: next_sandbox_diagnostic_id(),
            started_at: Instant::now(),
            started_epoch_ms: diagnostic_epoch_millis(),
            pid: self
                .child
                .lock()
                .ok()
                .and_then(|child| child.as_ref().map(Child::id)),
            heartbeat: self.transport.heartbeat_sequence().load(Ordering::Acquire),
            underruns: self.underrun_count(),
            health: plugin_health_diagnostic_category(self.health()),
        };
        eprintln!(
            "float_sandbox_diag event={} op=save_state phase=start epoch_ms={} pid={:?} heartbeat={} underruns={} health={}",
            diagnostic.event_id,
            diagnostic.started_epoch_ms,
            diagnostic.pid,
            diagnostic.heartbeat,
            diagnostic.underruns,
            diagnostic.health,
        );
        Some(diagnostic)
    }

    fn finish_state_save_diagnostic(&self, diagnostic: StateSaveDiagnostic, result: &'static str) {
        let elapsed_ms = diagnostic.started_at.elapsed().as_millis();
        eprintln!(
            "float_sandbox_diag event={} op=save_state phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pid={:?} heartbeat_start={} heartbeat_end={} underruns_start={} underruns_end={} health_start={} health_end={} result={}",
            diagnostic.event_id,
            diagnostic.started_epoch_ms,
            diagnostic_epoch_millis(),
            elapsed_ms,
            diagnostic.pid,
            diagnostic.heartbeat,
            self.transport.heartbeat_sequence().load(Ordering::Acquire),
            diagnostic.underruns,
            self.underrun_count(),
            diagnostic.health,
            plugin_health_diagnostic_category(self.health()),
            result,
        );
    }

    /// Clears processor history in the child while preserving its loaded state.
    pub fn reset_for_offline_render(&self) -> Result<(), SandboxError> {
        let base = self.input_sequence.load(Ordering::Acquire);
        if self.cross_process && !self.wait_for_output_offline(base) {
            return Err(SandboxError::Unhealthy);
        }
        if !self.cross_process {
            for sample in self.local_delay_left.iter().chain(&self.local_delay_right) {
                sample.store(0.0_f32.to_bits(), Ordering::Relaxed);
            }
            self.local_delay_cursor.store(0, Ordering::Relaxed);
            self.last_block_valid.store(false, Ordering::Release);
            self.last_block_frames.store(0, Ordering::Release);
        } else {
            let timeout = if self.reset_requires_control_thread {
                SANDBOX_VST3_RESET_TIMEOUT
            } else {
                SANDBOX_CONTROL_TIMEOUT
            };
            let response = self.send_command_and_wait_timeout("reset\n", timeout)?;
            if response != "ok" {
                return Err(SandboxError::SharedMemory(format!(
                    "offline processor reset failed: {response}"
                )));
            }
        }
        self.offline_render_base.store(base, Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        self.last_block_frames.store(0, Ordering::Release);
        // Clear held voices on instruments before the first new render event.
        // AudioUnitReset/VST3 control-thread activation cycling also resets DSP, but some
        // sample instruments keep voices alive across those lifecycle calls.
        for channel in 0..16_u8 {
            for controller in [120_u8, 123_u8] {
                let _ = self.push_midi_event(SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xB0 | channel, controller, 0],
                });
            }
        }
        Ok(())
    }

    /// Rebases host-side sequencing after offline warmup without resetting the plug-in.
    ///
    /// Call only from an offline service thread after warmup input has stopped.
    /// This waits for the final published block, then treats all warmup output as
    /// pre-render history and invalidates the cached block shape. It does not send
    /// a command to the child or alter plug-in state.
    pub fn rebase_offline_render_after_warmup(&self) -> Result<(), SandboxError> {
        let base = self.input_sequence.load(Ordering::Acquire);
        if self.cross_process && !self.wait_for_output_offline(base) {
            return Err(SandboxError::Unhealthy);
        }
        self.offline_render_base.store(base, Ordering::Release);
        self.output_sequence.store(base, Ordering::Release);
        self.last_block_valid.store(false, Ordering::Release);
        self.last_block_frames.store(0, Ordering::Release);
        Ok(())
    }

    /// Saves the VST3 plug-in state from the child process.
    pub fn save_state(&self) -> Result<Vec<u8>, SandboxError> {
        if !self.cross_process {
            return Ok(Vec::new());
        }
        let diagnostic = self.begin_state_save_diagnostic();
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("vst3-state-save-{}.bin", uuid::Uuid::new_v4()));
        let cmd = format!("save {}\n", path.display());
        let command_started = diagnostic.as_ref().map(|_| Instant::now());
        let (result_category, result) =
            match self.send_command_and_wait_timeout(&cmd, SANDBOX_STATE_TIMEOUT) {
                Err(error) => (
                    sandbox_error_diagnostic_category(
                        &error,
                        command_started.map_or(Duration::ZERO, |started| started.elapsed()),
                    ),
                    Err(error),
                ),
                Ok(response) if plugin_state_response_category(&response) != "ok" => (
                    "plugin_error",
                    Err(SandboxError::SharedMemory(format!(
                        "save state failed: {}",
                        response
                    ))),
                ),
                Ok(_) => match std::fs::read(&path) {
                    Ok(bytes) => ("ok", Ok(bytes)),
                    Err(error) => ("io_error", Err(SandboxError::Io(error))),
                },
            };
        let _ = std::fs::remove_file(&path);
        if let Some(diagnostic) = diagnostic {
            self.finish_state_save_diagnostic(diagnostic, result_category);
        }
        result
    }

    /// Loads the VST3 plug-in state into the child process.
    pub fn load_state(&self, state: &[u8]) -> Result<(), SandboxError> {
        self.load_state_detailed(state).map(|_| ())
    }

    /// Loads state and reports when a VST3 controller rejects component state.
    ///
    /// A successful component restore is retained even when the optional
    /// controller synchronization fails. Callers can surface that condition
    /// without making the audio processor unavailable.
    pub fn load_state_detailed(
        &self,
        state: &[u8],
    ) -> Result<PluginStateRestoreOutcome, SandboxError> {
        if !self.cross_process {
            return Ok(PluginStateRestoreOutcome::Complete);
        }
        let temp_dir = std::env::temp_dir();
        let path = temp_dir.join(format!("vst3-state-load-{}.bin", uuid::Uuid::new_v4()));
        std::fs::write(&path, state)?;
        let cmd = format!("load {}\n", path.display());
        let res = self.send_command_and_wait_timeout(&cmd, SANDBOX_STATE_TIMEOUT)?;
        let _ = std::fs::remove_file(&path);
        parse_state_restore_response(&res)
    }

    /// Reads one display-domain parameter value from the child, outside the RT path.
    ///
    /// This is how a host re-reads values a plug-in changed by itself, for
    /// example after restoring an opaque state blob. Tenants that do not
    /// implement the query report [`SandboxError::UnknownParameter`].
    pub fn read_parameter(&self, parameter_id: u32) -> Result<f64, SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::UnknownParameter(parameter_id.to_string()));
        }
        let response = self.send_command_and_wait(&format!("param {parameter_id}\n"))?;
        response
            .strip_prefix("ok ")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .ok_or_else(|| SandboxError::UnknownParameter(parameter_id.to_string()))
    }

    /// Creates the plug-in view and returns its size.
    pub fn view_create(&self) -> Result<(i32, i32), SandboxError> {
        if !self.cross_process {
            return Ok((0, 0));
        }
        let res = self.send_command_and_wait("view_create\n")?;
        if res.starts_with("ok ") {
            let parts: Vec<&str> = res.split_whitespace().collect();
            if parts.len() == 3 {
                let w = parts[1].parse::<i32>().unwrap_or(0);
                let h = parts[2].parse::<i32>().unwrap_or(0);
                // Only a view that exists can have changed the plug-in's state.
                self.editor_opened.store(true, Ordering::Release);
                return Ok((w, h));
            }
        }
        Err(SandboxError::SharedMemory(format!(
            "view_create failed: {}",
            res
        )))
    }

    /// Opens a child-owned native editor window.
    ///
    /// The title is copied into the bounded command line and is never treated
    /// as a native handle. Parent-process view pointers cannot cross this API.
    pub fn open_editor(&self, title: &str) -> Result<(i32, i32), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let title = title.replace(['\n', '\r'], " ");
        let res = self.send_command_and_wait_timeout(
            &format!("editor_open {title}\n"),
            SANDBOX_EDITOR_TIMEOUT,
        )?;
        if let Some(rest) = res.strip_prefix("ok ") {
            let mut parts = rest.split_whitespace();
            let width = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let height = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            // Only an editor that opened can have changed the plug-in's state.
            self.editor_opened.store(true, Ordering::Release);
            return Ok((width, height));
        }
        Err(SandboxError::SharedMemory(format!(
            "editor_open failed: {res}"
        )))
    }

    /// Brings the child-owned editor window to the foreground.
    pub fn focus_editor(&self) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let res = self.send_command_and_wait_timeout("editor_focus\n", SANDBOX_EDITOR_TIMEOUT)?;
        (res == "ok")
            .then_some(())
            .ok_or_else(|| SandboxError::SharedMemory(format!("editor_focus failed: {res}")))
    }

    /// Resizes the child-owned editor window.
    pub fn resize_editor(&self, width: i32, height: i32) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let cmd = format!("editor_resize {} {}\n", width.max(1), height.max(1));
        let res = self.send_command_and_wait_timeout(&cmd, SANDBOX_EDITOR_TIMEOUT)?;
        if res == "ok" {
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor_resize failed: {}",
                res
            )))
        }
    }

    /// Returns the child-owned editor's current size, or `None` when closed.
    pub fn editor_status(&self) -> Result<Option<(i32, i32)>, SandboxError> {
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        let res = self.send_command_and_wait_timeout("editor_status\n", SANDBOX_EDITOR_TIMEOUT)?;
        if res == "closed" {
            return Ok(None);
        }
        let mut parts = res.strip_prefix("open ").unwrap_or("").split_whitespace();
        let width = parts.next().and_then(|value| value.parse().ok());
        let height = parts.next().and_then(|value| value.parse().ok());
        match (width, height) {
            (Some(width), Some(height)) => Ok(Some((width, height))),
            _ => Err(SandboxError::SharedMemory(format!(
                "editor_status failed: {res}"
            ))),
        }
    }

    /// Reads the sandbox process's AppKit activation policy, when available.
    pub fn app_activation_policy(&self) -> Result<Option<i32>, SandboxError> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = self;
            Ok(None)
        }
        #[cfg(target_os = "macos")]
        {
            if !self.cross_process {
                return Ok(None);
            }
            let response =
                self.send_command_and_wait_timeout("editor_policy\n", SANDBOX_EDITOR_TIMEOUT)?;
            let value = response
                .strip_prefix("ok ")
                .and_then(|value| value.parse::<i32>().ok());
            let policy = value.ok_or_else(|| {
                SandboxError::SharedMemory(
                    "native editor activation policy query failed".to_owned(),
                )
            })?;
            Ok(Some(policy))
        }
    }

    /// Closes the editor while keeping the audio processor alive.
    pub fn close_editor(&self) -> Result<(), SandboxError> {
        if !self.cross_process {
            return Ok(());
        }
        let res = self.send_command_and_wait_timeout("editor_close\n", SANDBOX_EDITOR_TIMEOUT)?;
        if res == "ok" {
            // The supervisor owns draining: it must commit queued EndEdit
            // events (and roll back unfinished gestures) before consuming
            // WindowClosed. Draining here would discard those CommandBus edits.
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor_close failed: {}",
                res
            )))
        }
    }

    /// Restores a rejected native-editor value without opening a new gesture.
    ///
    /// VST3 values use normalized `[0, 1]` units; AUv2 values use the
    /// component's display/plain units. The child applies this on its bounded
    /// control worker and suppresses the matching native callback.
    pub fn restore_editor_parameter(
        &self,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), SandboxError> {
        if !value.is_finite() {
            return Err(SandboxError::SharedMemory(
                "invalid editor parameter value".to_owned(),
            ));
        }
        if !self.cross_process {
            return Err(SandboxError::SharedMemory(
                "native editor unavailable".to_owned(),
            ));
        }
        // The child may apply the restore even if its response is lost or the
        // request times out. Invalidate any capture boundary before sending it.
        let _restore_guard = self.begin_editor_restore();
        let response =
            self.send_command_and_wait(&format!("editor_restore {parameter_id} {value}\n"))?;
        if response == "ok" {
            Ok(())
        } else {
            Err(SandboxError::SharedMemory(format!(
                "editor parameter restore failed: {response}"
            )))
        }
    }

    /// Takes at most `max` captured Space presses; the remainder stays queued for the next call.
    ///
    /// Each physical press is counted once in the child; the swap makes the host read it exactly
    /// once, so the caller forwards one transport toggle per returned unit.
    pub fn take_transport_toggles(&self, max: u32) -> u32 {
        self.transport.take_editor_transport_toggles(max)
    }

    /// Drains up to `max_events` native parameter callbacks on the non-RT side.
    ///
    /// The fixed-capacity ring is shared with the child. Events are copied into
    /// owned memory before this call returns, so the returned batch is safe to
    /// validate and forward through CommandBus.
    pub fn drain_editor_events(&self, max_events: usize) -> SandboxEditorEventBatch {
        // Serialize host-side drain progress with capture-token checks. The
        // child producer never takes this mutex; its callback remains bounded
        // to the existing lock-free shared ring.
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let published = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let mut next = self
            .editor_read_sequence
            .load(Ordering::Relaxed)
            .saturating_add(1);
        let mut dropped = 0;
        if published >= next.saturating_add(MAX_EDITOR_EVENTS as u64) {
            let first = published - MAX_EDITOR_EVENTS as u64 + 1;
            dropped = first.saturating_sub(next);
            next = first;
        }
        let limit = max_events.min(MAX_EDITOR_EVENTS);
        let mut events = Vec::with_capacity(limit.min(published.saturating_sub(next) as usize));
        while next <= published && events.len() < limit {
            let Some(event) = self.transport.read_editor_event(next) else {
                dropped = dropped.saturating_add(1);
                next = next.saturating_add(1);
                continue;
            };
            events.push(event);
            next = next.saturating_add(1);
        }
        let was_uncertain = gesture_state.uncertain;
        let protected_loss = dropped != 0
            && self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > self.editor_read_sequence.load(Ordering::Acquire);
        if protected_loss {
            gesture_state.uncertain = true;
        } else if dropped != 0 {
            gesture_state.authoritative_capture_required = true;
        }
        if protected_loss
            || events
                .iter()
                .any(|event| !self.transport.editor_event_is_external(event.kind as u32))
        {
            gesture_state.consumer_pending = true;
        }
        let mut saw_close_boundary = false;
        for event in &events {
            if self.transport.editor_event_is_external(event.kind as u32) {
                gesture_state.authoritative_capture_required = true;
                continue;
            }
            if saw_close_boundary && event.kind != SandboxEditorEventKind::WindowClosed {
                // The consumer stops at the first close boundary. Any later
                // parameter callback cannot be safely applied in that session.
                gesture_state.uncertain = true;
            }
            match event.kind {
                SandboxEditorEventKind::ExternalState => {
                    unreachable!("external event already handled")
                }
                SandboxEditorEventKind::BeginEdit | SandboxEditorEventKind::SyntheticBeginEdit => {
                    if !gesture_state.active.insert(event.gesture_id) {
                        gesture_state.uncertain = true;
                    }
                    if gesture_state.active.len() > MAX_EDITOR_EVENTS {
                        gesture_state.uncertain = true;
                    }
                }
                SandboxEditorEventKind::EndEdit | SandboxEditorEventKind::SyntheticEndEdit => {
                    if !gesture_state.active.remove(&event.gesture_id) {
                        gesture_state.uncertain = true;
                    }
                }
                SandboxEditorEventKind::WindowClosed => {
                    // Closing ends the gesture lifecycle. The consumer must
                    // still commit or roll back tracked gestures before
                    // capture can resume; prior uncertainty remains latched.
                    gesture_state.active.clear();
                    gesture_state.close_boundary_pending = true;
                    saw_close_boundary = true;
                }
                SandboxEditorEventKind::PerformEdit
                | SandboxEditorEventKind::SyntheticPerformEdit => {
                    if !event.value.is_finite() || !gesture_state.active.contains(&event.gesture_id)
                    {
                        gesture_state.uncertain = true;
                    }
                }
            }
        }
        let publication_sequence = next.saturating_sub(1);
        self.editor_read_sequence
            .store(publication_sequence, Ordering::Relaxed);
        if gesture_state.uncertain && !was_uncertain {
            gesture_state.authoritative_capture_required = true;
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        let capture_uncertain = gesture_state.uncertain;
        if sandbox_diagnostics_enabled() && (!events.is_empty() || dropped != 0) {
            let mut counts = [0_u64; 9];
            for event in &events {
                counts[event.kind as usize] += 1;
                if event.kind == SandboxEditorEventKind::BeginEdit
                    || event.kind == SandboxEditorEventKind::EndEdit
                {
                    eprintln!(
                        "float_livecap phase={:?} parameter={} gesture={}",
                        event.kind, event.parameter_id, event.gesture_id
                    );
                }
            }
            eprintln!(
                "float_sandbox_diag op=editor_events epoch_ms={} counts={counts:?} dropped={dropped} active={} uncertain={} pending={} close={} sequence={publication_sequence} restart_flags={}",
                diagnostic_epoch_millis(),
                gesture_state.active.len(),
                gesture_state.uncertain,
                gesture_state.consumer_pending,
                gesture_state.close_boundary_pending,
                self.transport
                    .restart_component_flags()
                    .load(Ordering::Acquire)
            );
        }
        SandboxEditorEventBatch {
            events,
            dropped,
            publication_sequence,
            capture_uncertain,
        }
    }

    /// Acknowledges an editor event batch after its CommandBus and rollback
    /// effects have completed. Active gestures, dropped events, and close
    /// boundaries require their separate safety paths and cannot be acked here.
    pub fn acknowledge_editor_events(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let protected = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || gesture_state.close_boundary_pending
            || !gesture_state.active.is_empty()
            || publication_sequence != read
            || protected > read
            || self.editor_has_active_user_gesture()
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            return false;
        }
        gesture_state.consumer_pending = false;
        if self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            != protected
        {
            gesture_state.consumer_pending = true;
            return false;
        }
        true
    }

    /// Acknowledges a closed-editor boundary after all tracked gesture commits
    /// or rollbacks have completed. Pre-existing event loss remains latched.
    pub fn acknowledge_editor_close(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let protected = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if !gesture_state.close_boundary_pending
            || gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || protected > read
            || self.editor_has_active_user_gesture()
            || publication_sequence != read
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            return false;
        }
        gesture_state.consumer_pending = false;
        gesture_state.close_boundary_pending = false;
        gesture_state.consumer_attached = false;
        if self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            != protected
        {
            gesture_state.uncertain = true;
            gesture_state.consumer_pending = true;
            return false;
        }
        true
    }

    /// Keeps external-state capture disabled when the host cannot restore a
    /// gesture to a committed value it can prove.
    pub fn mark_editor_capture_uncertain(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gesture_state.uncertain = true;
        gesture_state.authoritative_capture_required = true;
        gesture_state.consumer_pending = true;
        self.editor_uncertainty_revision
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Attaches the host gesture consumer for one native-editor session.
    ///
    /// Callbacks published before this boundary cannot be user gestures because
    /// no editor session existed. They are absorbed as opaque vendor state and
    /// require a later authoritative full-state commit instead of parameter
    /// commands.
    pub fn attach_editor_consumer(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if gesture_state.consumer_attached {
            return;
        }
        self.absorb_unattended_editor_events(&mut gesture_state);
        gesture_state.consumer_attached = true;
    }

    /// Detaches a consumer whose native view failed before a session existed.
    pub fn detach_editor_consumer_after_failed_open(&self) {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gesture_state.consumer_attached = false;
    }

    /// Settles an overflow or orphan value callback as an opaque vendor state
    /// change. No parameter command or rollback is performed.
    pub fn acknowledge_editor_external_state_change(&self, publication_sequence: u64) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if publication_sequence != read
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read
            || self.active_editor_restores.load(Ordering::Acquire) != 0
            || self.editor_has_active_user_gesture()
            || gesture_state.close_boundary_pending
        {
            return false;
        }
        gesture_state.active.clear();
        let was_uncertain = gesture_state.uncertain;
        gesture_state.uncertain = false;
        gesture_state.authoritative_capture_required = true;
        gesture_state.consumer_pending = false;
        if was_uncertain {
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        self.transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire)
            <= read
    }

    fn absorb_unattended_editor_events(&self, gesture_state: &mut SandboxEditorGestureState) {
        let published = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let read = self.editor_read_sequence.load(Ordering::Acquire);
        if published != read {
            self.editor_read_sequence
                .store(published, Ordering::Release);
            gesture_state.active.clear();
            gesture_state.uncertain = false;
            gesture_state.authoritative_capture_required = true;
            gesture_state.consumer_pending = false;
            gesture_state.close_boundary_pending = false;
            self.editor_uncertainty_revision
                .fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Returns a capture token when the native editor is at a drained,
    /// gesture-free boundary.
    ///
    /// Callers must revalidate the token after reading plug-in state and again
    /// before committing that state. This detects editor activity visible
    /// through the sandbox event protocol; it cannot detect vendor UI changes
    /// that do not emit editor events.
    pub fn editor_capture_token(&self) -> Option<SandboxEditorCaptureToken> {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !gesture_state.consumer_attached {
            self.absorb_unattended_editor_events(&mut gesture_state);
        }
        let event_sequence = self
            .transport
            .editor_event_sequence()
            .load(Ordering::Acquire);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || gesture_state.consumer_pending
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read_sequence
            || (gesture_state.consumer_attached && self.editor_has_active_user_gesture())
            || self.active_editor_restores.load(Ordering::Acquire) != 0
        {
            if sandbox_diagnostics_enabled() {
                eprintln!(
                    "float_livecap capture_block active={} uncertain={} pending={} close={} published={event_sequence} read={read_sequence} restores={}",
                    gesture_state.active.len(),
                    gesture_state.uncertain,
                    gesture_state.consumer_pending,
                    gesture_state.close_boundary_pending,
                    self.active_editor_restores.load(Ordering::Acquire)
                );
            }
            return None;
        }
        // Close the producer race between the first sequence read and token
        // construction. A later publish still invalidates the token at the
        // caller's post-capture recheck.
        let protected_sequence = self
            .transport
            .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
            .load(Ordering::Acquire);
        if protected_sequence > read_sequence {
            return None;
        }
        Some(SandboxEditorCaptureToken {
            event_sequence,
            read_sequence,
            restore_revision: self.editor_restore_revision.load(Ordering::Acquire),
            uncertainty_revision: self.editor_uncertainty_revision.load(Ordering::Acquire),
            authoritative_capture_required: gesture_state.authoritative_capture_required
                || self
                    .transport
                    .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                    .load(Ordering::Acquire)
                    != gesture_state.captured_vendor_sequence,
            protected_sequence,
            vendor_sequence: self
                .transport
                .atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .load(Ordering::Acquire),
        })
    }

    /// Reports a known in-flight editor boundary without treating latched
    /// uncertainty alone as an active gesture.
    pub fn editor_has_unsettled_events(&self) -> bool {
        let gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        !gesture_state.active.is_empty()
            || (!gesture_state.uncertain && gesture_state.consumer_pending)
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                > read_sequence
            || self.editor_has_active_user_gesture()
            || self.active_editor_restores.load(Ordering::Acquire) != 0
    }

    /// Whether the producer has a user Begin without a matching End.
    pub fn editor_has_active_user_gesture(&self) -> bool {
        self.transport
            .atomic_u64(EDITOR_ACTIVE_GESTURES)
            .load(Ordering::Acquire)
            != 0
    }
    /// Classifies VST3 bare values and explicitly attributed vendor notifications.
    pub fn is_external_editor_event(&self, kind: SandboxEditorEventKind) -> bool {
        self.transport.editor_event_is_external(kind as u32)
    }

    fn begin_editor_restore(&self) -> SandboxEditorRestoreGuard<'_> {
        self.active_editor_restores.fetch_add(1, Ordering::AcqRel);
        self.editor_restore_revision.fetch_add(1, Ordering::AcqRel);
        SandboxEditorRestoreGuard {
            active_restores: &self.active_editor_restores,
            restore_revision: &self.editor_restore_revision,
        }
    }

    /// Reports whether a previously issued capture token still describes the
    /// current drained native-editor boundary.
    pub fn editor_capture_token_is_current(&self, token: SandboxEditorCaptureToken) -> bool {
        let gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        !gesture_state.uncertain
            && gesture_state.active.is_empty()
            && !gesture_state.consumer_pending
            && !gesture_state.close_boundary_pending
            && self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                == token.protected_sequence
            && token.protected_sequence <= read_sequence
            && (!gesture_state.consumer_attached || !self.editor_has_active_user_gesture())
            && self.active_editor_restores.load(Ordering::Acquire) == 0
            && self.editor_restore_revision.load(Ordering::Acquire) == token.restore_revision
            && self.editor_uncertainty_revision.load(Ordering::Acquire)
                == token.uncertainty_revision
    }

    /// Clears recoverable editor uncertainty only after the captured full state
    /// has been committed through the project persistence transaction.
    pub fn acknowledge_authoritative_editor_state(&self, token: SandboxEditorCaptureToken) -> bool {
        let mut gesture_state = self
            .editor_gesture_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_sequence = self.editor_read_sequence.load(Ordering::Acquire);
        if gesture_state.uncertain
            || !gesture_state.active.is_empty()
            || gesture_state.consumer_pending
            || gesture_state.close_boundary_pending
            || self
                .transport
                .atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .load(Ordering::Acquire)
                != token.protected_sequence
            || token.protected_sequence > read_sequence
            || (gesture_state.consumer_attached && self.editor_has_active_user_gesture())
            || self.active_editor_restores.load(Ordering::Acquire) != 0
            || self.editor_restore_revision.load(Ordering::Acquire) != token.restore_revision
            || self.editor_uncertainty_revision.load(Ordering::Acquire)
                != token.uncertainty_revision
        {
            return false;
        }
        gesture_state.authoritative_capture_required = self
            .transport
            .atomic_u64(EDITOR_VENDOR_SEQUENCE)
            .load(Ordering::Acquire)
            != token.vendor_sequence;
        gesture_state.captured_vendor_sequence = token.vendor_sequence;
        self.editor_uncertainty_revision
            .fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Returns the latency reported to PDC.
    pub const fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    /// Returns the dynamic latency reported by the child plug-in.
    pub fn dynamic_latency_samples(&self) -> u32 {
        if self.cross_process {
            self.transport.child_delay_samples().load(Ordering::Acquire)
                + SANDBOX_TRANSPORT_LATENCY_BLOCKS * self.block_frames as u32
        } else {
            self.latency_samples
        }
    }

    /// Returns how many RT blocks fell back because the child was late or dead.
    pub fn underrun_count(&self) -> u64 {
        self.underruns.load(Ordering::Acquire)
    }

    /// Returns how the child recovered events of input blocks it skipped.
    ///
    /// Lock-free and allocation-free; the counters are cumulative for the
    /// lifetime of this chain's shared memory.
    pub fn input_event_diagnostics(&self) -> SandboxInputEventDiagnostics {
        let stat = |index| {
            self.transport
                .input_event_stat(index)
                .load(Ordering::Relaxed)
        };
        SandboxInputEventDiagnostics {
            recovered_blocks: stat(INPUT_STAT_RECOVERED_BLOCKS),
            lost_blocks: stat(INPUT_STAT_LOST_BLOCKS),
            dropped_events: stat(INPUT_STAT_DROPPED_EVENTS),
        }
    }

    /// Returns true when this chain is backed by a child process.
    pub const fn is_cross_process(&self) -> bool {
        self.cross_process
    }

    /// Returns true if the child plugin's latency is clamped.
    pub fn is_latency_clamped(&self) -> bool {
        self.transport.latency_clamped().load(Ordering::Acquire) != 0
    }

    /// Returns the raw (unclamped) latency reported by the child plugin.
    pub fn raw_latency_samples(&self) -> u32 {
        self.transport.raw_latency_samples().load(Ordering::Acquire)
    }

    /// Kills the child process for crash-containment tests.
    pub fn kill_child_for_test(&self) {
        let Ok(mut child) = self.child.lock() else {
            return;
        };
        if let Some(child) = &mut *child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Marks the child process unhealthy; subsequent RT calls bypass.
    pub fn mark_unhealthy(&self) {
        self.set_health(PluginHealth::Unavailable);
    }

    /// Marks the instance as deliberately closed before engine-owned teardown.
    pub fn mark_intentionally_closed(&self) {
        self.set_health(PluginHealth::IntentionallyClosed);
    }

    /// Returns the current coarse health state.
    pub fn health(&self) -> PluginHealth {
        PluginHealth::from_code(self.transport.health().load(Ordering::Acquire))
    }

    /// Overrides how long a stale heartbeat is tolerated before the child is
    /// declared hung. Intended for tests; production uses [`SANDBOX_HANG_DEADLINE`].
    pub fn set_hang_deadline(&self, deadline: Duration) {
        if let Ok(mut monitor) = self.monitor.lock() {
            monitor.hang_deadline = deadline;
        }
    }

    /// Polls child process and heartbeat state from a non-RT owner.
    pub fn poll_health(&self) -> PluginHealth {
        let current = self.health();
        if matches!(
            current,
            PluginHealth::Crashed | PluginHealth::Unavailable | PluginHealth::IntentionallyClosed
        ) {
            return current;
        }
        let mut child = match self.child.lock() {
            Ok(child) => child,
            Err(_) => {
                self.set_health(PluginHealth::Crashed);
                return PluginHealth::Crashed;
            }
        };
        let Some(child) = &mut *child else {
            return PluginHealth::Available;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                let health = if current == PluginHealth::IntentionallyClosed {
                    PluginHealth::IntentionallyClosed
                } else {
                    PluginHealth::Crashed
                };
                self.set_health(health);
                return health;
            }
            Ok(None) => {}
        }
        let mut monitor = match self.monitor.lock() {
            Ok(monitor) => monitor,
            Err(_) => {
                self.set_health(PluginHealth::Crashed);
                return PluginHealth::Crashed;
            }
        };
        let heartbeat = self.transport.heartbeat_sequence().load(Ordering::Acquire);
        let stale = monitor.observe_heartbeat(heartbeat);
        if stale > monitor.hang_deadline {
            self.set_health(PluginHealth::Crashed);
            return PluginHealth::Crashed;
        }
        // A missed output deadline is already handled and counted by the RT
        // reader. Bypassing a live child here would suppress new audio until
        // the next Service health poll, turning a short miss into a long gap.
        // Only process/heartbeat failures control the persistent bypass state.
        let health = if stale > SANDBOX_HEARTBEAT_DEADLINE {
            PluginHealth::BypassedUnhealthy
        } else {
            PluginHealth::Available
        };
        self.set_health(health);
        health
    }

    fn set_health(&self, health: PluginHealth) {
        self.transport
            .health()
            .store(health.code(), Ordering::Release);
    }

    /// Returns true when this chain is backed by a child process.
    pub fn has_child_process(&self) -> bool {
        self.child.lock().is_ok_and(|child| child.is_some())
    }

    /// Sends a deliberate child termination request for non-RT graph teardown.
    pub fn shutdown_child(&self) {
        let _ = self.shutdown_child_with_status();
    }

    /// Stops the child with the normal bounded teardown, returning whether it
    /// exited before the supervisor had to force-kill it.
    pub fn shutdown_child_with_status(&self) -> bool {
        self.mark_intentionally_closed();
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        if let Some(child) = &mut *child {
            let start = Instant::now();
            let timeout = Duration::from_millis(500);
            while start.elapsed() < timeout {
                if let Ok(Some(_)) = child.try_wait() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
            false
        } else {
            true
        }
    }

    /// Applies one sample-accurate parameter event without allocation or locks.
    pub fn push_parameter_event(&self, event: SandboxParameterEvent) -> bool {
        if event.parameter_id == 0 {
            self.transport
                .gain_bits()
                .store(event.value.to_bits(), Ordering::Release);
        }

        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;

        let mut current_count = self
            .transport
            .param_event_count(block)
            .load(Ordering::Acquire);
        loop {
            if current_count >= MAX_BLOCK_PARAM_EVENTS as u32 {
                return false;
            }
            match self
                .transport
                .param_event_count(block)
                .compare_exchange_weak(
                    current_count,
                    current_count + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                Ok(_) => break,
                Err(actual) => current_count = actual,
            }
        }

        let index = current_count as usize;
        self.transport
            .param_event_id(block, index)
            .store(event.parameter_id, Ordering::Release);
        self.transport
            .param_event_offset(block, index)
            .store(event.sample_offset as i32, Ordering::Release);
        self.transport
            .param_event_value(block, index)
            .store(event.value.to_bits(), Ordering::Release);

        self.last_event_offset
            .store(event.sample_offset, Ordering::Release);
        self.last_event_id
            .store(event.parameter_id, Ordering::Release);
        true
    }

    /// Queues one sample-accurate MIDI note event without allocation or locks.
    pub fn push_note_event(&self, event: SandboxNoteEvent) -> bool {
        let channel = event.channel.min(15);
        let status = if event.note_on {
            0x90 | channel
        } else {
            0x80 | channel
        };
        self.push_midi_event(SandboxMidiEvent {
            sample_offset: event.sample_offset,
            data: [
                status,
                event.key.min(127),
                if event.note_on {
                    event.velocity.min(127)
                } else {
                    0
                },
            ],
        })
    }

    /// Queues one sample-accurate raw MIDI event without allocation or locks.
    pub fn push_midi_event(&self, event: SandboxMidiEvent) -> bool {
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        let mut current_count = self
            .transport
            .note_event_count(block)
            .load(Ordering::Acquire);
        loop {
            if current_count >= MAX_BLOCK_PARAM_EVENTS as u32 {
                return false;
            }
            match self
                .transport
                .note_event_count(block)
                .compare_exchange_weak(
                    current_count,
                    current_count + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                Ok(_) => break,
                Err(actual) => current_count = actual,
            }
        }
        let index = current_count as usize;
        self.transport
            .note_event_offset(block, index)
            .store(event.sample_offset, Ordering::Release);
        self.transport
            .note_event_key(block, index)
            .store(u32::from(event.data[1]), Ordering::Release);
        let flags = u32::from(event.data[2]) | (u32::from(event.data[0]) << 8);
        self.transport
            .note_event_flags(block, index)
            .store(flags, Ordering::Release);
        true
    }

    /// Returns queued raw MIDI events for bridge contract tests.
    #[doc(hidden)]
    pub fn queued_midi_events_for_test(&self) -> Vec<SandboxMidiEvent> {
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        let count = self
            .transport
            .note_event_count(block)
            .load(Ordering::Acquire)
            .min(MAX_BLOCK_PARAM_EVENTS as u32) as usize;
        (0..count)
            .map(|index| {
                let flags = self
                    .transport
                    .note_event_flags(block, index)
                    .load(Ordering::Acquire);
                SandboxMidiEvent {
                    sample_offset: self
                        .transport
                        .note_event_offset(block, index)
                        .load(Ordering::Acquire),
                    data: [
                        ((flags >> 8) & 0xff) as u8,
                        self.transport
                            .note_event_key(block, index)
                            .load(Ordering::Acquire) as u8,
                        (flags & 0xff) as u8,
                    ],
                }
            })
            .collect()
    }

    /// Last accepted event offset, exposed for bridge timing tests.
    pub fn last_event_offset(&self) -> Option<u32> {
        let value = self.last_event_offset.load(Ordering::Acquire);
        (value != u32::MAX).then_some(value)
    }

    /// Begins a fixed-size block accumulation.
    pub fn begin_block(&self, frames: usize) -> bool {
        if frames > self.block_frames {
            return false;
        }
        for sample in &self.input_block {
            sample.store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Sets one stereo input frame for the current block.
    pub fn set_input_frame(&self, frame: usize, left: f32, right: f32) -> bool {
        if frame >= self.block_frames {
            return false;
        }
        let offset = frame * CHANNELS;
        self.input_block[offset].store(left.to_bits(), Ordering::Relaxed);
        self.input_block[offset + 1].store(right.to_bits(), Ordering::Relaxed);
        true
    }

    /// Reserves the next input sequence for publication.
    ///
    /// The event slot that pushes made after this publication will target is
    /// invalidated and emptied *before* the local sequence advances, so a push
    /// can never land in a slot that still carries an older generation's
    /// events. Lock-free and allocation-free.
    fn advance_input_sequence(&self) -> u64 {
        let upcoming = self.input_sequence.load(Ordering::Acquire) + 1;
        self.transport.reset_input_slot(upcoming + 1);
        self.input_sequence.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Publishes the input block and reads the fixed-latency output block if available.
    pub fn process_block_rt(&self, frames: usize) -> bool {
        let frames = frames.min(self.block_frames);
        if self.health() != PluginHealth::Available {
            self.copy_input_to_output(frames);
            return false;
        }
        let sequence = self.advance_input_sequence();

        self.transport
            .write_input(sequence, frames, &self.input_block, true);
        if !self.cross_process {
            self.process_locally(sequence, frames);
            if let Some(main_output) = self
                .bus_outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            {
                self.transport.mirror_legacy_output_to_bus(
                    sequence,
                    frames,
                    main_output.index as usize,
                );
            }
        }
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected == 0 {
            self.clear_output(frames);
            return false;
        }
        if self.transport.output_sequence().load(Ordering::Acquire) < expected
            || !self.transport.has_output_block(expected)
        {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            self.copy_input_to_output(frames);
            return false;
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        self.transport
            .read_output(expected, previous_frames, &self.output_block);
        fence(Ordering::SeqCst);
        if !self.transport.has_output_block(expected) {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            self.copy_input_to_output(frames);
            return false;
        }
        self.output_sequence.store(expected, Ordering::Release);
        true
    }

    /// Publishes preallocated input buses and reads the corresponding fixed
    /// latency outputs without allocating or taking a lock.
    ///
    /// Bus order and channel widths are validated against the child ready
    /// descriptor. Unsupported layouts fail before publication, so a sidechain
    /// or auxiliary output is never silently folded into the main bus.
    pub fn process_buses_rt(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> bool {
        self.process_buses_rt_block(frames, inputs, outputs).ready
    }

    /// Processes one preallocated bus block without allocation, locking, or waiting.
    pub fn process_buses_rt_block(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let ready = matches!(
            self.process_buses_rt_impl(frames, inputs, outputs),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    /// Processes one preallocated bus block while waiting for the preceding child output.
    ///
    /// This method is for offline or service-thread rendering only. It has a
    /// bounded wait and therefore cannot hang when the child exits.
    pub fn process_buses_offline_block(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> SandboxBusBlock {
        self.process_offline_block_generic(frames, inputs, outputs)
            .map(|outcome| match outcome {
                SandboxOfflineBlockOutcome::Ready(block)
                | SandboxOfflineBlockOutcome::Priming(block) => block,
            })
            .unwrap_or_else(|error| SandboxBusBlock {
                output_frames: error.output_frames,
                ready: false,
            })
    }

    /// Offline variant of [`Self::process_bus_buffers_rt_block`] with a bounded wait.
    ///
    /// For offline or service-thread rendering only.
    pub fn process_bus_buffers_offline_block(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        self.process_offline_block_generic(frames, inputs, &mut AtomicSinks(outputs))
            .map(|outcome| match outcome {
                SandboxOfflineBlockOutcome::Ready(block)
                | SandboxOfflineBlockOutcome::Priming(block) => block,
            })
            .unwrap_or_else(|error| SandboxBusBlock {
                output_frames: error.output_frames,
                ready: false,
            })
    }

    /// Checked offline variant that distinguishes expected reset latency from a real failure.
    pub fn process_bus_buffers_offline_block_checked(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> Result<SandboxOfflineBlockOutcome, SandboxOfflineBlockError> {
        self.process_offline_block_generic(frames, inputs, &mut AtomicSinks(outputs))
    }

    /// Queues transport state for the upcoming audio block without allocation or locks.
    pub fn push_transport_info(&self, info: SandboxTransportInfo) {
        let next_sequence = self.input_sequence.load(Ordering::Acquire) + 1;
        let block = next_sequence as usize % SANDBOX_RING_BLOCKS;
        self.transport.write_transport_info(block, &info);
    }

    /// Processes engine-owned atomic bus buffers without allocation, locking, or waiting.
    ///
    /// Validation, block counting and results are identical to
    /// [`Self::process_buses_rt_block`].
    pub fn process_bus_buffers_rt_block(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
    ) -> SandboxBusBlock {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let ready = matches!(
            self.process_buses_rt_impl(frames, inputs, &mut AtomicSinks(outputs)),
            SandboxBlockStatus::Ready
        );
        SandboxBusBlock {
            output_frames,
            ready,
        }
    }

    /// Processes engine-owned atomic bus buffers with explicit transport context without allocation, locking, or waiting.
    pub fn process_bus_buffers_rt_block_with_transport(
        &self,
        frames: usize,
        inputs: &[SandboxBusBuffer],
        outputs: &[SandboxBusBuffer],
        transport_info: Option<&SandboxTransportInfo>,
    ) -> SandboxBusBlock {
        if let Some(info) = transport_info {
            self.push_transport_info(*info);
        }
        self.process_bus_buffers_rt_block(frames, inputs, outputs)
    }

    fn process_offline_block_generic<S: BusSources + ?Sized, O: BusSinks + ?Sized>(
        &self,
        frames: usize,
        inputs: &S,
        outputs: &mut O,
    ) -> Result<SandboxOfflineBlockOutcome, SandboxOfflineBlockError> {
        let output_frames = self.last_block_frames.load(Ordering::Acquire);
        let sequence = self
            .input_sequence
            .load(Ordering::Acquire)
            .saturating_add(1);
        if self.cross_process && self.poll_health() != PluginHealth::Available {
            self.record_invalid_bus_block(frames);
            self.last_block_frames
                .store(frames.min(self.block_frames), Ordering::Release);
            self.last_block_valid.store(false, Ordering::Release);
            outputs.zero(output_frames);
            return Err(SandboxOfflineBlockError { output_frames });
        }
        if sequence > 1 && !self.wait_for_output_offline(sequence.saturating_sub(1)) {
            self.record_invalid_bus_block(frames);
            self.last_block_frames
                .store(frames.min(self.block_frames), Ordering::Release);
            self.last_block_valid.store(false, Ordering::Release);
            outputs.zero(output_frames);
            return Err(SandboxOfflineBlockError { output_frames });
        }
        let status = self.process_buses_rt_impl(frames, inputs, outputs);
        if status == SandboxBlockStatus::Ready {
            let expected = sequence.saturating_sub(1);
            if expected != 0 {
                let previous_frames =
                    self.transport
                        .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
                        .load(Ordering::Acquire)
                        .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
                if !self.wait_for_output_offline(expected) {
                    outputs.zero(previous_frames);
                    return Err(SandboxOfflineBlockError {
                        output_frames: previous_frames,
                    });
                }
            }
        }
        let block = SandboxBusBlock {
            output_frames,
            ready: status == SandboxBlockStatus::Ready,
        };
        match status {
            SandboxBlockStatus::Ready => Ok(SandboxOfflineBlockOutcome::Ready(block)),
            SandboxBlockStatus::Priming => Ok(SandboxOfflineBlockOutcome::Priming(block)),
            SandboxBlockStatus::Failed => Err(SandboxOfflineBlockError { output_frames }),
        }
    }

    /// Compatibility wrapper returning only the child-ready bit.
    pub fn process_buses_offline(
        &self,
        frames: usize,
        inputs: &[SandboxInputBus<'_>],
        outputs: &mut [SandboxOutputBus<'_>],
    ) -> bool {
        self.process_buses_offline_block(frames, inputs, outputs)
            .ready
    }

    fn process_buses_rt_impl<S: BusSources + ?Sized, O: BusSinks + ?Sized>(
        &self,
        frames: usize,
        inputs: &S,
        outputs: &mut O,
    ) -> SandboxBlockStatus {
        let output_frames = self
            .last_block_frames
            .swap(frames.min(self.block_frames), Ordering::AcqRel);
        let previous_valid = self.last_block_valid.load(Ordering::Acquire);
        self.last_block_valid.store(false, Ordering::Release);
        let output_frames = output_frames.max(frames.min(self.block_frames));
        if frames > self.block_frames
            || inputs.count() > MAX_AUDIO_BUSES
            || outputs.count() > MAX_AUDIO_BUSES
        {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        let active_input_count = self
            .bus_inputs
            .iter()
            .filter(|descriptor| descriptor.active)
            .count();
        let active_output_count = self
            .bus_outputs
            .iter()
            .filter(|descriptor| descriptor.active)
            .count();
        if self
            .bus_inputs
            .iter()
            .chain(self.bus_outputs.iter())
            .any(|descriptor| {
                descriptor.active
                    && (descriptor.index as usize >= MAX_AUDIO_BUSES
                        || descriptor.channels != 1 && descriptor.channels != 2)
            })
        {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        if inputs.count() != active_input_count || outputs.count() != active_output_count {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        for position in 0..inputs.count() {
            let Some(descriptor) = self.bus_inputs.iter().filter(|d| d.active).nth(position) else {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            };
            if inputs.index(position) != descriptor.index
                || inputs.channels(position) != descriptor.channels
                || !inputs.valid(position, frames)
                || (0..position).any(|previous| inputs.index(previous) == inputs.index(position))
            {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            }
        }
        for position in 0..outputs.count() {
            let Some(descriptor) = self.bus_outputs.iter().filter(|d| d.active).nth(position)
            else {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            };
            if outputs.index(position) != descriptor.index
                || outputs.channels(position) != descriptor.channels
                || !outputs.valid(position, self.block_frames)
                || (0..position).any(|previous| outputs.index(previous) == outputs.index(position))
            {
                self.record_invalid_bus_block(frames);
                outputs.zero(output_frames);
                return SandboxBlockStatus::Failed;
            }
        }
        if self.health() != PluginHealth::Available {
            self.record_invalid_bus_block(frames);
            outputs.zero(output_frames);
            return SandboxBlockStatus::Failed;
        }
        let sequence = self.advance_input_sequence();
        self.input_block
            .iter()
            .take(frames * CHANNELS)
            .for_each(|sample| sample.store(0.0_f32.to_bits(), Ordering::Relaxed));
        for descriptor in self
            .bus_inputs
            .iter()
            .filter(|descriptor| descriptor.active)
        {
            self.transport
                .clear_bus_input(sequence, descriptor.index as usize, frames);
        }
        let main_input_index = self
            .bus_inputs
            .iter()
            .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            .map(|descriptor| descriptor.index);
        for position in 0..inputs.count() {
            let index = inputs.index(position);
            let channels = inputs.channels(position);
            self.transport
                .write_bus_input_with(sequence, index as usize, frames, |frame| {
                    let left = inputs.left(position, frame);
                    let right = if channels == 2 {
                        inputs.right(position, frame)
                    } else {
                        0.0
                    };
                    (left, right)
                });
            if Some(index) == main_input_index {
                for frame in 0..frames {
                    self.input_block[frame * CHANNELS]
                        .store(inputs.left(position, frame).to_bits(), Ordering::Relaxed);
                    self.input_block[frame * CHANNELS + 1]
                        .store(inputs.right(position, frame).to_bits(), Ordering::Relaxed);
                }
            }
        }
        if let Some(main_input_index) = main_input_index
            && !(0..inputs.count()).any(|position| inputs.index(position) == main_input_index)
        {
            self.transport
                .clear_bus_input(sequence, main_input_index as usize, frames);
        }
        // The bus API has already written every active bus, including Main.
        // Publish the compatibility audio block without mirroring Main a
        // second time into the shared bus ring.
        self.transport
            .write_input(sequence, frames, &self.input_block, false);
        if !self.cross_process {
            self.process_locally(sequence, frames);
            if let Some(main_output) = self
                .bus_outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
            {
                self.transport.mirror_legacy_output_to_bus(
                    sequence,
                    frames,
                    main_output.index as usize,
                );
            }
        }
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected <= self.offline_render_base.load(Ordering::Acquire) {
            outputs.zero(output_frames);
            self.last_block_valid.store(true, Ordering::Release);
            return SandboxBlockStatus::Priming;
        }
        if self.transport.output_sequence().load(Ordering::Acquire) < expected
            || !self.transport.has_output_block(expected)
        {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            outputs.zero(output_frames);
            self.last_block_valid.store(true, Ordering::Release);
            return SandboxBlockStatus::Failed;
        }
        if !previous_valid {
            outputs.zero(output_frames);
            self.last_block_valid.store(true, Ordering::Release);
            return SandboxBlockStatus::Failed;
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        for position in 0..outputs.count() {
            let index = outputs.index(position) as usize;
            let channels = outputs.channels(position);
            for frame in 0..previous_frames.min(self.block_frames) {
                let (left, right) = self.transport.bus_output_frame(expected, index, frame);
                outputs.set_left(position, frame, left);
                if channels == 2 {
                    outputs.set_right(position, frame, right);
                }
            }
        }
        fence(Ordering::SeqCst);
        if !self.transport.has_output_block(expected) {
            self.underruns.fetch_add(1, Ordering::AcqRel);
            outputs.zero(output_frames);
            self.last_block_valid.store(true, Ordering::Release);
            return SandboxBlockStatus::Failed;
        }
        self.output_sequence.store(expected, Ordering::Release);
        self.last_block_valid.store(true, Ordering::Release);
        SandboxBlockStatus::Ready
    }

    fn record_invalid_bus_block(&self, frames: usize) {
        let sequence = self.advance_input_sequence();
        let frames = frames.min(self.block_frames);
        self.input_block
            .iter()
            .take(frames * CHANNELS)
            .for_each(|sample| sample.store(0.0_f32.to_bits(), Ordering::Relaxed));
        self.transport
            .write_input(sequence, frames, &self.input_block, true);
        if !self.cross_process {
            self.process_locally(sequence, frames);
        }
    }

    /// Processes one block for a non-RT offline render, waiting for the child result.
    ///
    /// Unlike [`Self::process_block_rt`], this method may yield while a cross-process
    /// tenant finishes the fixed-latency block. It must never be called from an audio
    /// callback.
    pub fn process_block_offline(&self, frames: usize) -> bool {
        let frames = frames.min(self.block_frames);
        if self.health() != PluginHealth::Available {
            self.copy_input_to_output(frames);
            return false;
        }
        let sequence = self.advance_input_sequence();

        // The child processes the latest published sequence and only recovers
        // the events of skipped blocks. Offline rendering can run faster than
        // the child and must not publish a newer block until the preceding one
        // has been consumed, or that block's audio would be skipped.
        if !self.wait_for_output_offline(sequence.saturating_sub(1)) {
            self.copy_input_to_output(frames);
            return false;
        }

        self.transport
            .write_input(sequence, frames, &self.input_block, true);
        if !self.cross_process {
            self.process_locally(sequence, frames);
        }
        let expected = sequence.saturating_sub(u64::from(SANDBOX_TRANSPORT_LATENCY_BLOCKS));
        if expected <= self.offline_render_base.load(Ordering::Acquire) {
            self.clear_output(frames);
            return false;
        }

        if !self.wait_for_output_offline(expected) {
            self.copy_input_to_output(frames);
            return false;
        }
        let previous_frames = self
            .transport
            .input_frame_count(expected as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        self.transport
            .read_output(expected, previous_frames, &self.output_block);
        self.output_sequence.store(expected, Ordering::Release);
        true
    }

    fn wait_for_output_offline(&self, expected: u64) -> bool {
        if expected == 0 {
            return true;
        }
        let deadline = Instant::now() + SANDBOX_HEARTBEAT_DEADLINE;
        while self.transport.output_sequence().load(Ordering::Acquire) < expected {
            if self.health() != PluginHealth::Available || Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
        }
        self.transport.has_output_block(expected)
    }

    /// Returns one stereo output frame from the last processed block.
    pub fn output_frame(&self, frame: usize) -> Option<(f32, f32)> {
        if frame >= self.block_frames {
            return None;
        }
        let offset = frame * CHANNELS;
        Some((
            f32::from_bits(self.output_block[offset].load(Ordering::Acquire)),
            f32::from_bits(self.output_block[offset + 1].load(Ordering::Acquire)),
        ))
    }

    /// Processes one interleaved stereo block through the RT contract.
    pub fn process_interleaved_block_rt(&self, input: &[f32], output: &mut [f32]) -> bool {
        let samples = input.len().min(output.len()).min(BLOCK_SAMPLES);
        let frames = samples / CHANNELS;
        let _ = self.begin_block(frames);
        for frame in 0..frames {
            let offset = frame * CHANNELS;
            let _ = self.set_input_frame(frame, input[offset], input[offset + 1]);
        }
        let ready = self.process_block_rt(frames);
        for frame in 0..frames {
            let offset = frame * CHANNELS;
            if let Some((left, right)) = self.output_frame(frame) {
                output[offset] = left;
                output[offset + 1] = right;
            }
        }
        ready
    }

    fn copy_input_to_output(&self, frames: usize) {
        for sample in 0..frames * CHANNELS {
            self.output_block[sample].store(
                self.input_block[sample].load(Ordering::Relaxed),
                Ordering::Release,
            );
        }
    }

    fn clear_output(&self, frames: usize) {
        for sample in 0..frames * CHANNELS {
            self.output_block[sample].store(0.0_f32.to_bits(), Ordering::Release);
        }
    }

    fn process_locally(&self, sequence: u64, frames: usize) {
        self.transport.begin_output_block(sequence);
        let gain = f64::from_bits(self.transport.gain_bits().load(Ordering::Acquire)) as f32;
        let delay = self
            .transport
            .child_delay_samples()
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_LATENCY_SAMPLES as u32) as usize;
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            for channel in 0..CHANNELS {
                let sample = frame * CHANNELS + channel;
                let value = f32::from_bits(self.input_block[sample].load(Ordering::Acquire)) * gain;
                let output = if delay == 0 {
                    value
                } else {
                    let cursor = self.local_delay_cursor.load(Ordering::Acquire) % delay;
                    let line = if channel == 0 {
                        &self.local_delay_left
                    } else {
                        &self.local_delay_right
                    };
                    let delayed =
                        f32::from_bits(line[cursor].swap(value.to_bits(), Ordering::AcqRel));
                    if channel == 1 {
                        self.local_delay_cursor.fetch_add(1, Ordering::AcqRel);
                    }
                    delayed
                };
                self.transport
                    .output_sample(block, sample)
                    .store(output.to_bits(), Ordering::Release);
            }
        }
        self.transport.publish_output_block(sequence);
    }
}

impl Drop for SandboxGainChain {
    fn drop(&mut self) {
        self.mark_intentionally_closed();
        if let Ok(mut child) = self.child.lock()
            && let Some(child) = &mut *child
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Idle pacing for a sandbox child's block loop.
///
/// The child has one callback period to pick up a new block, so it spins briefly
/// after the last one. Spinning unconditionally costs a full core per hosted
/// plug-in even in silence, which is what made a stray child so expensive: a
/// child whose supervisor died kept a core busy until it was killed by hand.
struct IdleBackoff {
    spins: u32,
}

impl IdleBackoff {
    /// Roughly half a millisecond of spinning, well inside one callback period.
    const SPIN_BUDGET: u32 = 512;
    /// Idle poll interval once the spin budget is spent.
    const IDLE_SLEEP: Duration = Duration::from_micros(200);

    const fn new() -> Self {
        Self { spins: 0 }
    }

    /// Records that a block arrived, so the next gap gets the full spin budget.
    fn woke(&mut self) {
        self.spins = 0;
    }

    /// Waits a little for the next block without burning a core on silence.
    fn idle(&mut self) {
        if self.spins < Self::SPIN_BUDGET {
            self.spins += 1;
            std::thread::yield_now();
        } else {
            std::thread::sleep(Self::IDLE_SLEEP);
        }
    }
}

/// Notices that the supervisor has gone away.
///
/// A child normally exits when the supervisor clears `health`. If the supervisor
/// dies without doing that — a crash, a killed test binary, an interrupted CLI —
/// nothing else ever tells the child to stop: it is reparented to init and runs
/// forever. Comparing the parent id against the one recorded at startup catches
/// exactly that, and is cheap enough to poll a few times a second.
struct ParentWatch {
    #[cfg(unix)]
    parent: u32,
    last_check: Instant,
}

enum PluginWorkerCommand {
    Save(PathBuf, std::sync::mpsc::SyncSender<String>),
    Load(PathBuf, std::sync::mpsc::SyncSender<String>),
    Parameter(u32, std::sync::mpsc::SyncSender<String>),
    RestoreProcessor(u32, f64, std::sync::mpsc::SyncSender<String>),
    AudioUnitReset(std::sync::mpsc::SyncSender<String>),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    WindowClosed,
    WindowClosedSync(std::sync::mpsc::SyncSender<String>),
    Quit(std::sync::mpsc::SyncSender<String>),
}

fn worker_request(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
) -> String {
    worker_request_timeout(tx, command, SANDBOX_CONTROL_TIMEOUT)
}

/// Waits for a state request while servicing the child's main run loop.
///
/// Plug-ins such as Kontakt 8 (AU) restore state by dispatching work onto the
/// main queue and waiting for it from the calling thread. Blocking the main
/// thread in `recv_timeout` deadlocks that handshake until the timeout fires.
fn worker_request_pumping(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
    timeout: Duration,
) -> String {
    let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
    if tx.try_send(command(response_tx)).is_err() {
        return "error worker_busy".to_owned();
    }
    let deadline = Instant::now() + timeout;
    loop {
        match response_rx.recv_timeout(Duration::from_millis(2)) {
            Ok(response) => return response,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return "error worker_timeout".to_owned();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() >= deadline {
            return "error worker_timeout".to_owned();
        }
        native_editor::NativeEditor::pump_main_run_loop();
    }
}

fn worker_request_timeout(
    tx: &std::sync::mpsc::SyncSender<PluginWorkerCommand>,
    command: impl FnOnce(std::sync::mpsc::SyncSender<String>) -> PluginWorkerCommand,
    timeout: Duration,
) -> String {
    // Windows plug-ins (Massive X) SendMessage from their processing thread to
    // windows owned by this main thread. Blocking here without retrieving
    // messages deadlocks that call until the timeout, which turned an editor
    // close boundary into `worker_timeout` after a vendor preset change.
    #[cfg(windows)]
    {
        worker_request_pumping(tx, command, timeout)
    }
    #[cfg(not(windows))]
    {
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        if tx.try_send(command(response_tx)).is_err() {
            return "error worker_busy".to_owned();
        }
        response_rx
            .recv_timeout(timeout)
            .unwrap_or_else(|_| "error worker_timeout".to_owned())
    }
}

fn editor_close_diagnostic_category(response: &str) -> &'static str {
    match response {
        "ok" => "ok",
        "error worker_busy" => "worker_busy",
        "error worker_timeout" => "worker_timeout",
        _ => "worker_error",
    }
}

#[derive(Default)]
#[cfg(feature = "vst3-child")]
struct Vst3EditorStageTimings {
    loop_prefix: Duration,
    accessory_policy: Duration,
    main_run_loop: Duration,
    restart_service: Duration,
    parameter_service: Duration,
    editor_events: Duration,
    command_wait: Duration,
    view_setup: Duration,
    window_setup: Duration,
    frame_attach: Duration,
    attached_run_loop: Duration,
    show: Duration,
    hide: Duration,
    close_boundary: Duration,
}

#[cfg(feature = "vst3-child")]
fn diagnostic_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

#[cfg(all(feature = "vst3-child", any(target_os = "macos", windows)))]
unsafe extern "C" fn float_native_vst3_resize(
    context: *mut std::ffi::c_void,
    width: i32,
    height: i32,
) -> i32 {
    // `context` is the live IPlugView pointer. The callback runs on the child
    // native UI thread and the view remains owned by `active_view` until close.
    unsafe { float_vst3::native_view_on_size(context, width, height) }
}

#[cfg(all(feature = "vst3-child", windows))]
unsafe extern "C" fn float_native_vst3_constrain(
    context: *mut std::ffi::c_void,
    width: *mut i32,
    height: *mut i32,
) -> i32 {
    unsafe { float_vst3::native_view_constrain_size(context, width, height) }
}

#[cfg(all(feature = "vst3-child", windows))]
unsafe extern "C" fn float_native_vst3_scale(context: *mut std::ffi::c_void, factor: f32) -> i32 {
    unsafe { float_vst3::native_view_set_content_scale(context, factor) }
}

#[cfg(all(feature = "vst3-child", any(target_os = "macos", windows)))]
unsafe extern "C" fn float_native_vst3_resize_window(
    context: *mut std::ffi::c_void,
    width: i32,
    height: i32,
) -> i32 {
    i32::from(native_editor::NativeEditor::resize_raw(
        context, width, height,
    ))
}

#[cfg(any(feature = "vst3-child", feature = "au-child"))]
extern "C" fn native_editor_event_callback(
    context: *mut std::ffi::c_void,
    kind: u32,
    parameter_id: u32,
    value: f64,
    gesture_id: u64,
) {
    // SAFETY: the callback is installed with the address of the child loop's
    // live SandboxTransport and is cleared when that processor is dropped.
    let transport = unsafe { context.cast::<SandboxTransport>().as_ref() };
    let Some(transport) = transport else {
        return;
    };
    let Some(kind) = SandboxEditorEventKind::from_raw(kind) else {
        // Unknown event kinds must invalidate any capture boundary instead of
        // silently disappearing from the sequence checked by the host.
        transport.push_unrecognized_editor_event(kind);
        return;
    };
    // Gesture boundaries do not use their value. Preserve them even if a
    // vendor supplies a non-finite placeholder; PerformEdit is also published
    // so the host can conservatively reject capture after seeing it.
    if kind.is_perform() && !value.is_finite() {
        transport.push_editor_event(SandboxEditorEvent {
            kind,
            parameter_id,
            value,
            gesture_id,
        });
        return;
    }
    transport.push_editor_event(SandboxEditorEvent {
        kind,
        parameter_id,
        value,
        gesture_id,
    });
}

/// Bounded work per child tick; the native counter keeps the remainder.
#[cfg(any(
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
    all(windows, feature = "vst3-child")
))]
const MAX_NATIVE_TOGGLES_PER_PUBLISH: u32 = 64;

/// Moves Space presses counted by the native editor window into the shared counter (child side).
#[cfg(any(
    all(target_os = "macos", any(feature = "vst3-child", feature = "au-child")),
    all(windows, feature = "vst3-child")
))]
fn publish_native_transport_toggles(transport: &SandboxTransport) {
    let pressed =
        native_editor::NativeEditor::take_transport_toggles(MAX_NATIVE_TOGGLES_PER_PUBLISH);
    if pressed > 0 {
        transport
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(u64::from(pressed), Ordering::AcqRel);
    }
}

impl ParentWatch {
    const CHECK_PERIOD: Duration = Duration::from_millis(250);

    fn new() -> Self {
        Self {
            #[cfg(unix)]
            parent: std::os::unix::process::parent_id(),
            last_check: Instant::now(),
        }
    }

    /// Returns true once the process has been reparented, at most every 250 ms.
    fn parent_is_gone(&mut self) -> bool {
        if self.last_check.elapsed() < Self::CHECK_PERIOD {
            return false;
        }
        self.last_check = Instant::now();
        #[cfg(unix)]
        {
            let current_parent = std::os::unix::process::parent_id();
            current_parent != self.parent || current_parent == 1
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

/// Ends a foreign plug-in child after its host loop returned.
///
/// Plug-in state has been handed back and the processor torn down by then, so
/// nothing is lost by skipping static destructors. Running them is what left
/// Kontakt 8 children crashing in `QApplication::~QApplication` or blocked
/// forever in `BAppModule::deInit` after the DAW had exited.
pub fn exit_plugin_child(result: Result<(), SandboxError>) -> ! {
    use std::io::Write as _;
    let code = match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("float-plugin-host: {error}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    native_editor::NativeEditor::fast_exit(code)
}

/// One parameter event copied out of the shared input ring.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct InputParamEvent {
    parameter_id: u32,
    sample_offset: i32,
    value: f64,
}

/// Counters produced by one [`InputEventCollector::collect`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InputCollectStats {
    recovered_blocks: u64,
    lost_blocks: u64,
    dropped_events: u64,
}

/// Cumulative input-event recovery counters reported by a sandbox child.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxInputEventDiagnostics {
    /// Skipped input blocks whose events were recovered and replayed late.
    pub recovered_blocks: u64,
    /// Skipped input blocks whose events could not be recovered. Every such
    /// loss releases all notes the child had delivered and still held.
    pub lost_blocks: u64,
    /// Non-release events dropped because one processed block was full.
    pub dropped_events: u64,
}

/// Kind of a MIDI channel message as far as voice bookkeeping is concerned.
enum MidiVoiceEffect {
    NoteOn { channel: usize, key: u8 },
    NoteOff { channel: usize, key: u8 },
    SustainOn { channel: usize },
    SustainOff { channel: usize },
    AllNotesOff { channel: usize },
    Other,
}

fn midi_voice_effect(data: [u8; 3]) -> MidiVoiceEffect {
    let channel = usize::from(data[0] & 0x0f);
    let key = data[1] & 0x7f;
    match data[0] & 0xf0 {
        0x90 if data[2] != 0 => MidiVoiceEffect::NoteOn { channel, key },
        0x80 | 0x90 => MidiVoiceEffect::NoteOff { channel, key },
        0xb0 if data[1] == 64 && data[2] >= 64 => MidiVoiceEffect::SustainOn { channel },
        0xb0 if data[1] == 64 => MidiVoiceEffect::SustainOff { channel },
        // All Sound Off, All Notes Off and the mode messages that imply it.
        0xb0 if data[1] == 120 || (123..=127).contains(&data[1]) => {
            MidiVoiceEffect::AllNotesOff { channel }
        }
        _ => MidiVoiceEffect::Other,
    }
}

/// Child-side reader that turns the published input ring into one block's events.
///
/// Children process only the latest published input block; when they fall
/// behind, the blocks in between are never processed. Their events must still
/// reach the plug-in, or a skipped note-off leaves a voice sounding forever.
/// This collector therefore:
///
/// - replays the events of skipped blocks that are still intact (generation
///   validated, at most [`INPUT_CATCH_UP_WINDOW`] behind) at offset 0, in
///   order, followed by the latest block's own events at their offsets;
/// - coalesces skipped parameter changes to the last value per parameter;
/// - tracks the notes and sustain it has delivered, and when a skipped block
///   is unrecoverable releases all of them explicitly (VST3 receives MIDI CCs
///   only through its controller mapping, so CC 120/123 alone is not enough);
/// - never drops a release: one that does not fit the fixed block capacity is
///   owed and delivered first in the next block, and a note-on for an owed key
///   is dropped instead.
///
/// All storage is fixed-size; `collect` neither allocates nor blocks.
struct InputEventCollector {
    midi: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    midi_len: usize,
    params: [InputParamEvent; 2 * MAX_BLOCK_PARAM_EVENTS],
    param_len: usize,
    current_notes: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    current_params: [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    skipped_notes: [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
    skipped_params: [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    held: [u128; 16],
    sustained: u16,
    owed_note_offs: [u128; 16],
    owed_sustain_offs: u16,
    dropped: u64,
}

impl InputEventCollector {
    const CAPACITY: usize = MAX_BLOCK_PARAM_EVENTS;

    fn new() -> Self {
        let empty_midi = SandboxMidiEvent {
            sample_offset: 0,
            data: [0; 3],
        };
        Self {
            midi: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            midi_len: 0,
            params: [InputParamEvent::default(); 2 * MAX_BLOCK_PARAM_EVENTS],
            param_len: 0,
            current_notes: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            current_params: [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS],
            skipped_notes: [empty_midi; MAX_BLOCK_PARAM_EVENTS],
            skipped_params: [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS],
            held: [0; 16],
            sustained: 0,
            owed_note_offs: [0; 16],
            owed_sustain_offs: 0,
            dropped: 0,
        }
    }

    /// MIDI events to deliver for the block just collected, in delivery order.
    fn midi_events(&self) -> &[SandboxMidiEvent] {
        &self.midi[..self.midi_len]
    }

    /// Parameter changes to apply for the block just collected, in order.
    fn parameter_events(&self) -> &[InputParamEvent] {
        &self.params[..self.param_len]
    }

    /// Collects the events for processing `latest` after `last` was processed.
    fn collect(
        &mut self,
        transport: &SandboxTransport,
        last: u64,
        latest: u64,
    ) -> InputCollectStats {
        self.midi_len = 0;
        self.param_len = 0;
        self.dropped = 0;
        let mut stats = InputCollectStats::default();
        // Releases owed from a full block go first, before anything newer.
        self.flush_owed(0);

        let current =
            transport.read_input_events(latest, &mut self.current_notes, &mut self.current_params);
        let (current_note_count, current_param_count) = current.unwrap_or((0, 0));

        let first = last.saturating_add(1);
        let recover_from = first.max(latest.saturating_sub(INPUT_CATCH_UP_WINDOW).max(1));
        if recover_from > first {
            stats.lost_blocks += recover_from - first;
            self.release_all(0);
        }
        // Skipped parameter changes collapse to the last value per parameter.
        // They occupy the front of `params` and are applied at offset 0.
        for sequence in recover_from..latest {
            let Some((note_count, param_count)) = transport.read_input_events(
                sequence,
                &mut self.skipped_notes,
                &mut self.skipped_params,
            ) else {
                stats.lost_blocks += 1;
                self.release_all(0);
                continue;
            };
            stats.recovered_blocks += 1;
            for index in 0..note_count {
                let mut event = self.skipped_notes[index];
                event.sample_offset = 0;
                // Leave room for the latest block's own events; releases may
                // still use it because they are never dropped.
                self.deliver(event, current_note_count);
            }
            for index in 0..param_count {
                let event = self.skipped_params[index];
                if let Some(existing) = self.params[..self.param_len]
                    .iter_mut()
                    .find(|existing| existing.parameter_id == event.parameter_id)
                {
                    existing.value = event.value;
                } else if self.param_len < MAX_BLOCK_PARAM_EVENTS {
                    self.params[self.param_len] = InputParamEvent {
                        sample_offset: 0,
                        ..event
                    };
                    self.param_len += 1;
                } else {
                    self.dropped += 1;
                }
            }
        }

        if current.is_none() {
            // The latest block was overwritten while it was being copied.
            stats.lost_blocks += 1;
            self.release_all(0);
        }
        for index in 0..current_note_count {
            self.deliver(self.current_notes[index], 0);
        }
        for index in 0..current_param_count {
            self.params[self.param_len] = self.current_params[index];
            self.param_len += 1;
        }
        stats.dropped_events = self.dropped;
        stats
    }

    fn has_room(&self, reserved: usize) -> bool {
        self.midi_len + reserved < Self::CAPACITY
    }

    fn push_raw(&mut self, sample_offset: u32, data: [u8; 3]) {
        self.midi[self.midi_len] = SandboxMidiEvent {
            sample_offset,
            data,
        };
        self.midi_len += 1;
    }

    fn deliver(&mut self, event: SandboxMidiEvent, reserved: usize) {
        match midi_voice_effect(event.data) {
            MidiVoiceEffect::NoteOn { channel, key } => {
                let bit = 1_u128 << key;
                if self.owed_note_offs[channel] & bit != 0 || !self.has_room(reserved) {
                    self.dropped += 1;
                    return;
                }
                self.push_raw(event.sample_offset, event.data);
                self.held[channel] |= bit;
            }
            MidiVoiceEffect::NoteOff { channel, key } => {
                let bit = 1_u128 << key;
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                    self.held[channel] &= !bit;
                    self.owed_note_offs[channel] &= !bit;
                } else if self.held[channel] & bit != 0 {
                    self.owed_note_offs[channel] |= bit;
                }
            }
            MidiVoiceEffect::SustainOn { channel } => {
                if self.owed_sustain_offs & (1 << channel) != 0 || !self.has_room(reserved) {
                    self.dropped += 1;
                    return;
                }
                self.push_raw(event.sample_offset, event.data);
                self.sustained |= 1 << channel;
            }
            MidiVoiceEffect::SustainOff { channel } => {
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                    self.sustained &= !(1 << channel);
                    self.owed_sustain_offs &= !(1 << channel);
                } else if self.sustained & (1 << channel) != 0 {
                    self.owed_sustain_offs |= 1 << channel;
                }
            }
            MidiVoiceEffect::AllNotesOff { channel } => {
                if self.has_room(0) {
                    self.push_raw(event.sample_offset, event.data);
                } else {
                    self.dropped += 1;
                }
                // Plug-ins that ignore the CC (VST3 without a mapping) still
                // get explicit note-offs for every voice on the channel.
                self.owed_note_offs[channel] |= self.held[channel];
                self.flush_owed(event.sample_offset);
            }
            MidiVoiceEffect::Other => {
                if self.has_room(reserved) {
                    self.push_raw(event.sample_offset, event.data);
                } else {
                    self.dropped += 1;
                }
            }
        }
    }

    /// Owes a release for every delivered note and sustain, then emits what fits.
    fn release_all(&mut self, sample_offset: u32) {
        for channel in 0..16 {
            self.owed_note_offs[channel] |= self.held[channel];
        }
        self.owed_sustain_offs |= self.sustained;
        self.flush_owed(sample_offset);
    }

    /// Emits owed releases while the block has room; the rest stay owed.
    fn flush_owed(&mut self, sample_offset: u32) {
        for channel in 0..16_usize {
            if self.owed_sustain_offs & (1 << channel) != 0 && self.has_room(0) {
                self.push_raw(sample_offset, [0xb0 | channel as u8, 64, 0]);
                self.sustained &= !(1 << channel);
                self.owed_sustain_offs &= !(1 << channel);
            }
            while self.owed_note_offs[channel] != 0 && self.has_room(0) {
                let key = self.owed_note_offs[channel].trailing_zeros() as u8;
                let bit = 1_u128 << key;
                self.push_raw(sample_offset, [0x80 | channel as u8, key, 0]);
                self.held[channel] &= !bit;
                self.owed_note_offs[channel] &= !bit;
            }
        }
    }
}

/// Runs the deterministic audio child loop.
pub fn run_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    println!("ready");
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = IdleBackoff::new();
    let mut parent = ParentWatch::new();
    let mut delay = FixedDelay::new(
        transport
            .child_delay_samples()
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
    );
    let _scheduling = AudioWorkerScheduling::enter_pro_audio();
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(cmd) = cmd_rx.try_recv() {
            let mut parts = cmd.trim().splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let response = match action {
                "quit" => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    "ok".to_owned()
                }
                "reset" => {
                    delay = FixedDelay::new(
                        transport
                            .child_delay_samples()
                            .load(Ordering::Acquire)
                            .min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
                    );
                    "ok".to_owned()
                }
                "save" => {
                    let mut state = Vec::with_capacity(12);
                    state.extend_from_slice(b"FDGS");
                    state.extend_from_slice(
                        &transport.gain_bits().load(Ordering::Acquire).to_le_bytes(),
                    );
                    match std::fs::write(arg, state) {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    }
                }
                "load" => match std::fs::read(arg) {
                    Ok(state) if state.len() == 12 && &state[..4] == b"FDGS" => {
                        let mut gain = [0_u8; 8];
                        gain.copy_from_slice(&state[4..]);
                        transport
                            .gain_bits()
                            .store(u64::from_le_bytes(gain), Ordering::Release);
                        "ok".to_owned()
                    }
                    Ok(_) => "error invalid_state".to_owned(),
                    Err(error) => format!("error {error}"),
                },
                _ => "error unsupported_command".to_owned(),
            };
            println!("{response}");
            std::io::stdout().flush()?;
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if sequence == last_sequence {
            idle.idle();
            continue;
        }
        idle.woke();
        transport.begin_output_block(sequence);
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let gain = f64::from_bits(transport.gain_bits().load(Ordering::Acquire)) as f32;
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let output_block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames.min(MAX_SANDBOX_BLOCK_FRAMES) {
            for channel in 0..CHANNELS {
                let sample = frame * CHANNELS + channel;
                let input = f32::from_bits(
                    transport
                        .input_sample(input_block, sample)
                        .load(Ordering::Acquire),
                );
                let processed = delay.process(channel, input * gain);
                transport
                    .output_sample(output_block, sample)
                    .store(processed.to_bits(), Ordering::Release);
            }
        }
        // The tenant advertises a default Main output bus, so typed bus reads
        // must see the same block as the legacy stereo transport. Without this
        // mirror every bus-API caller received silence.
        transport.mirror_legacy_output_to_bus(sequence, frames.min(MAX_SANDBOX_BLOCK_FRAMES), 0);
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Runs the deterministic multi-bus regression tenant in a child process.
pub fn run_multibus_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    let inputs = vec![
        SandboxBusDescriptor {
            index: 0,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Main,
            channels: 2,
            active: true,
            name: "Main".to_owned(),
        },
        SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        },
    ];
    let outputs = vec![
        SandboxBusDescriptor {
            index: 0,
            direction: SandboxBusDirection::Output,
            role: SandboxBusRole::Main,
            channels: 2,
            active: true,
            name: "Main".to_owned(),
        },
        SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Output,
            role: SandboxBusRole::Auxiliary,
            channels: 1,
            active: true,
            name: "Auxiliary".to_owned(),
        },
    ];
    transport.initialize_bus_descriptors(&inputs, &outputs);
    let ready = ReadyMessage {
        latency: transport.child_delay_samples().load(Ordering::Acquire),
        parameters: Vec::new(),
        bus_inputs: inputs,
        bus_outputs: outputs,
        accepts_midi: false,
        is_instrument: false,
        offline_rendering_enabled: None,
    };
    println!("ready {}", serde_json::to_string(&ready).unwrap());
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut main_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut main_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut side_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut side_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut auxiliary = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = IdleBackoff::new();
    let mut parent = ParentWatch::new();
    let _scheduling = AudioWorkerScheduling::enter_pro_audio();
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(command) = cmd_rx.try_recv() {
            let mut parts = command.trim().splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let argument = parts.next().unwrap_or("");
            let response = match action {
                "quit" => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    "ok".to_owned()
                }
                "save" => match std::fs::write(argument, b"FDMB") {
                    Ok(()) => "ok".to_owned(),
                    Err(error) => format!("error {error}"),
                },
                "load" => match std::fs::read(argument) {
                    Ok(state) if state == b"FDMB" => "ok".to_owned(),
                    Ok(_) => "error invalid_state".to_owned(),
                    Err(error) => format!("error {error}"),
                },
                _ => "error unsupported_command".to_owned(),
            };
            println!("{response}");
            std::io::stdout().flush()?;
            if action == "quit" {
                return Ok(());
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if sequence == last_sequence {
            idle.idle();
            continue;
        }
        idle.woke();
        transport.begin_output_block(sequence);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let frames = transport
            .input_frame_count(block)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        transport.read_bus_input(sequence, 0, 2, frames, &mut main_left, &mut main_right);
        transport.read_bus_input(sequence, 1, 2, frames, &mut side_left, &mut side_right);
        for frame in 0..frames {
            output_left[frame] = main_left[frame] + 2.0 * side_left[frame];
            output_right[frame] = main_right[frame] + 2.0 * side_right[frame];
            auxiliary[frame] = 3.0 * main_left[frame];
        }
        transport.write_bus_output(sequence, 0, 2, frames, &output_left, &output_right);
        transport.write_bus_output(sequence, 1, 1, frames, &auxiliary, &[]);
        transport.write_legacy_output_from_bus(sequence, frames, &output_left, &output_right);
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Parameter id that makes the MIDI probe tenant stall for `value` milliseconds.
#[doc(hidden)]
pub const MIDI_PROBE_STALL_PARAMETER: u32 = 0x7fff_0001;

/// Runs the MIDI regression tenant in a child process.
///
/// It consumes input events exactly like the VST3/AU workers, through
/// [`InputEventCollector`], and models a synthesizer: every output sample is
/// the number of notes sounding after the block's events, counting a note
/// released while the sustain pedal is down as still sounding. A parameter
/// event for [`MIDI_PROBE_STALL_PARAMETER`] sleeps (at most 400 ms) so tests
/// can make the host publish several blocks while the child is behind.
#[doc(hidden)]
pub fn run_midi_probe_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    println!("ready");
    std::io::stdout().flush()?;
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut events = Box::new(InputEventCollector::new());
    let mut voices = [0_u128; 16];
    let mut sustained_voices = [0_u128; 16];
    let mut pedal = 0_u16;
    let mut output = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut last_sequence = 0_u64;
    let mut last_heartbeat = Instant::now();
    let mut idle = IdleBackoff::new();
    let mut parent = ParentWatch::new();
    let _scheduling = AudioWorkerScheduling::enter_pro_audio();
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            break;
        }
        while let Ok(command) = cmd_rx.try_recv() {
            let response = if command.trim() == "quit" {
                transport
                    .health()
                    .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                "ok"
            } else if command.trim() == "reset" {
                "ok"
            } else {
                "error unsupported_command"
            };
            println!("{response}");
            std::io::stdout().flush()?;
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if sequence == last_sequence {
            idle.idle();
            continue;
        }
        idle.woke();
        transport.begin_output_block(sequence);
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let stats = events.collect(&transport, last_sequence, sequence);
        transport.record_input_event_stats(stats);
        for event in events.midi_events() {
            match midi_voice_effect(event.data) {
                MidiVoiceEffect::NoteOn { channel, key } => {
                    voices[channel] |= 1 << key;
                    sustained_voices[channel] &= !(1 << key);
                }
                MidiVoiceEffect::NoteOff { channel, key } => {
                    if pedal & (1 << channel) != 0 && voices[channel] & (1 << key) != 0 {
                        sustained_voices[channel] |= 1 << key;
                    }
                    voices[channel] &= !(1 << key);
                }
                MidiVoiceEffect::SustainOn { channel } => pedal |= 1 << channel,
                MidiVoiceEffect::SustainOff { channel } => {
                    pedal &= !(1 << channel);
                    sustained_voices[channel] = 0;
                }
                // Deliberately ignored: a VST3 plug-in without a CC mapping
                // never sees these, so the probe must not rely on them.
                MidiVoiceEffect::AllNotesOff { .. } | MidiVoiceEffect::Other => {}
            }
        }
        let sounding: u32 = voices
            .iter()
            .zip(&sustained_voices)
            .map(|(held, sustained)| (held | sustained).count_ones())
            .sum();
        output[..frames].fill(sounding as f32);
        transport.write_legacy_output_from_bus(sequence, frames, &output, &output);
        transport.mirror_legacy_output_to_bus(sequence, frames, 0);
        transport.publish_output_block(sequence);
        last_sequence = sequence;
        for event in events.parameter_events() {
            if event.parameter_id == MIDI_PROBE_STALL_PARAMETER && event.value.is_finite() {
                std::thread::sleep(Duration::from_millis(event.value.clamp(0.0, 400.0) as u64));
            }
        }
    }
    Ok(())
}

/// Spawns an audio child that is orphaned on purpose and returns its pid.
///
/// Test-only. The child is started through a shell that exits immediately, so it
/// is reparented while its shared-memory `health` still says "run". That is the
/// state a crashed or killed supervisor leaves behind, and the child has to
/// notice it and stop by itself.
#[doc(hidden)]
pub fn spawn_orphaned_child_for_test(
    executable: impl AsRef<Path>,
    tenant: &str,
) -> Result<(u32, PathBuf), SandboxError> {
    let transport = SandboxTransport::create(0)?;
    let path = transport.path().to_path_buf();
    // The transport must outlive this call: dropping it deletes the backing file,
    // and the child would then fail to open it and exit for the wrong reason,
    // which would make the caller's test pass without proving anything. The
    // child's "ready" line is written to `<path>.ready` so the caller can tell
    // the two apart. The caller removes both files once the child is gone.
    std::mem::forget(transport);
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            // The shell outlives the spawn so the child records it as its parent,
            // then exits: that is what a supervisor crash looks like from the
            // child's side. A shell that exited first would already have handed
            // the child to init before it ever looked.
            "{} --tenant {} --audio-shm {} >{}.ready 2>&1 & echo $!; sleep 0.5",
            executable.as_ref().display(),
            tenant,
            path.display(),
            path.display(),
        ))
        .output()?;
    let pid = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|_| SandboxError::Unhealthy)?;
    Ok((pid, path))
}

/// Runs a test child that stays alive but never heartbeats or processes audio.
pub fn run_hung_audio_child(path: impl AsRef<Path>) -> Result<(), SandboxError> {
    let transport = SandboxTransport::open(path)?;
    println!("ready");
    std::io::stdout().flush()?;
    let mut parent = ParentWatch::new();
    while transport.health().load(Ordering::Acquire) == 1 {
        if parent.parent_is_gone() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Runs an SDK-backed VST3 audio child loop.
#[cfg(feature = "vst3-child")]
pub fn run_vst3_audio_child(
    path: impl AsRef<Path>,
    bundle: impl AsRef<Path>,
    class_id: Option<&str>,
) -> Result<(), SandboxError> {
    run_vst3_audio_child_with_options(path, bundle, class_id, SandboxPrepareOptions::default())
}

#[cfg(feature = "vst3-child")]
fn run_vst3_processor_worker(
    transport: Pin<Box<SandboxTransport>>,
    mut processor: float_vst3::Vst3Processor,
    command_rx: std::sync::mpsc::Receiver<PluginWorkerCommand>,
) -> Result<(), SandboxError> {
    let _scheduling = AudioWorkerScheduling::enter_pro_audio();
    let mut last_sequence = 0_u64;
    let bus_descriptor = processor.audio_bus_descriptor();
    let mut bus_input_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_input_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut last_heartbeat = Instant::now();
    let mut idle = IdleBackoff::new();
    let mut parent = ParentWatch::new();
    // Coalesce restores by parameter while stopped. The fixed array keeps a
    // preset/Undo burst bounded and preserves every distinct parameter.
    let mut pending_restores: [Option<(u32, f64)>; MAX_BLOCK_PARAM_EVENTS] =
        std::array::from_fn(|_| None);
    let mut events = Box::new(InputEventCollector::new());
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                PluginWorkerCommand::Save(path, response) => {
                    let _ = path;
                    let _ = response.send("error state_main_thread_only".to_owned());
                }
                PluginWorkerCommand::Load(path, response) => {
                    let _ = path;
                    let _ = response.send("error state_main_thread_only".to_owned());
                }
                PluginWorkerCommand::Parameter(_, response) => {
                    let _ = response.send("error unsupported_parameter_query".to_owned());
                }
                PluginWorkerCommand::RestoreProcessor(parameter_id, value, response) => {
                    let mut queued = false;
                    for slot in &mut pending_restores {
                        if slot.as_ref().is_some_and(|(id, _)| *id == parameter_id) {
                            *slot = Some((parameter_id, value));
                            queued = true;
                            break;
                        }
                    }
                    if !queued {
                        for slot in &mut pending_restores {
                            if slot.is_none() {
                                *slot = Some((parameter_id, value));
                                queued = true;
                                break;
                            }
                        }
                    }
                    let _ = response.send(if queued {
                        "ok".to_owned()
                    } else {
                        "error restore_queue_full".to_owned()
                    });
                }
                PluginWorkerCommand::AudioUnitReset(response) => {
                    let _ = response.send("error VST3 reset must run on control thread".to_owned());
                }
                PluginWorkerCommand::WindowClosed => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                }
                PluginWorkerCommand::WindowClosedSync(response) => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                    let _ = response.send("ok".to_owned());
                }
                PluginWorkerCommand::Quit(response) => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    let _ = response.send("ok".to_owned());
                    return Ok(());
                }
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let flags = transport.restart_component_flags().load(Ordering::Acquire);
        if flags & RESTART_PAUSE_REQUEST != 0 {
            transport
                .restart_component_flags()
                .fetch_or(RESTART_PAUSED, Ordering::AcqRel);
            while child_process_health_allows_work(transport.health().load(Ordering::Acquire))
                && transport.restart_component_flags().load(Ordering::Acquire)
                    & RESTART_PAUSE_REQUEST
                    != 0
            {
                if parent.parent_is_gone() {
                    transport.health().store(HEALTH_CRASHED, Ordering::Release);
                    break;
                }
                std::thread::yield_now();
            }
            transport
                .restart_component_flags()
                .fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
            continue;
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if sequence == last_sequence {
            idle.idle();
            continue;
        }
        idle.woke();
        transport.begin_output_block(sequence);
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let Some(transport_info) = transport.try_read_transport_info(input_block) else {
            // A ring-slot rewrite must not invent a tempo/position for the vendor.
            // Leave this block unpublished; the parent uses its normal underrun path.
            continue;
        };
        processor.set_transport_context(&float_vst3::Vst3TransportContext {
            sample_rate: transport_info.sample_rate,
            tempo: transport_info.tempo,
            project_time_samples: transport_info.project_time_samples,
            project_time_music: transport_info.project_time_music,
            bar_position_music: transport_info.bar_position_music,
            cycle_start_music: transport_info.cycle_start_music,
            cycle_end_music: transport_info.cycle_end_music,
            time_sig_numerator: transport_info.time_sig_numerator,
            time_sig_denominator: transport_info.time_sig_denominator,
            flags: transport_info.flags,
        });
        processor.clear_parameter_changes();
        processor.clear_note_events();
        for slot in &mut pending_restores {
            let Some((parameter_id, value)) = slot.take() else {
                continue;
            };
            processor.add_parameter_change(parameter_id, 0, value);
        }
        // Events of blocks skipped while this worker was behind are replayed
        // first; see `InputEventCollector`.
        let stats = events.collect(&transport, last_sequence, sequence);
        transport.record_input_event_stats(stats);
        for event in events.parameter_events() {
            let plain = event.value;
            if plain.is_finite() && (0.0..=1.0).contains(&plain) {
                processor.add_parameter_change(event.parameter_id, event.sample_offset, plain);
            }
        }
        for event in events.midi_events() {
            let _ = processor.add_midi_event(
                event.sample_offset as i32,
                event.data[0],
                event.data[1],
                event.data[2],
            );
        }
        for bus in &bus_descriptor.inputs {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.read_bus_input(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &mut bus_input_left[bus.index as usize],
                    &mut bus_input_right[bus.index as usize],
                );
            }
        }
        let mut input_left_iter = bus_input_left.iter();
        let mut input_right_iter = bus_input_right.iter();
        let native_inputs: [float_vst3::Vst3InputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.inputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                float_vst3::Vst3InputBus {
                    channels,
                    left: bus
                        .is_some_and(|bus| bus.active)
                        .then_some(&input_left_iter.next().expect("fixed bus slot")[..frames]),
                    right: (bus.is_some_and(|bus| bus.active) && channels == 2)
                        .then_some(&input_right_iter.next().expect("fixed bus slot")[..frames]),
                }
            });
        let mut output_left_iter = bus_output_left.iter_mut();
        let mut output_right_iter = bus_output_right.iter_mut();
        let mut native_outputs: [float_vst3::Vst3OutputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.outputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                let left = &mut output_left_iter.next().expect("fixed bus slot")[..frames];
                let right = &mut output_right_iter.next().expect("fixed bus slot")[..frames];
                float_vst3::Vst3OutputBus {
                    channels,
                    left,
                    right: if channels == 2 {
                        right
                    } else {
                        &mut right[..0]
                    },
                }
            });
        processor
            .process_buses(
                &native_inputs[..bus_descriptor.inputs.len().min(MAX_AUDIO_BUSES)],
                &mut native_outputs[..bus_descriptor.outputs.len().min(MAX_AUDIO_BUSES)],
            )
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        for (bus, output) in bus_descriptor.outputs.iter().zip(native_outputs.iter_mut()) {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.write_bus_output(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &output.left[..frames],
                    &output.right[..if bus.channels == 2 { frames } else { 0 }],
                );
                if bus.role == float_vst3::Vst3BusRole::Main {
                    transport.write_legacy_output_from_bus(
                        sequence,
                        frames,
                        &output.left[..frames],
                        &output.right[..if bus.channels == 2 { frames } else { 0 }],
                    );
                }
            }
        }
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

#[cfg(feature = "vst3-child")]
fn pause_vst3_worker(transport: &SandboxTransport) -> Result<(), SandboxError> {
    transport
        .restart_component_flags()
        .fetch_or(RESTART_PAUSE_REQUEST, Ordering::AcqRel);
    // The worker can sit inside the plug-in's process call for seconds while a
    // sample player loads an instrument; only a stall past the hang deadline
    // is a failure.
    let deadline = Instant::now() + SANDBOX_HANG_DEADLINE;
    while transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
        native_editor::NativeEditor::pump_events();
        if !child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
            return Err(SandboxError::Unhealthy);
        }
        if Instant::now() >= deadline {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            return Err(SandboxError::SharedMemory(
                "VST3 worker did not quiesce for control".to_owned(),
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

#[cfg(feature = "vst3-child")]
fn resume_vst3_worker(transport: &SandboxTransport) {
    transport
        .restart_component_flags()
        .fetch_and(!RESTART_PAUSE_REQUEST, Ordering::AcqRel);
}

#[cfg(feature = "vst3-child")]
fn finish_vst3_control_operation_while_paused(
    transport: &SandboxTransport,
    operation: impl FnOnce() -> Result<(), SandboxError>,
) -> Result<(), SandboxError> {
    if transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
        return Err(SandboxError::Unhealthy);
    }
    match operation() {
        Ok(()) => {
            resume_vst3_worker(transport);
            Ok(())
        }
        Err(error) => {
            // A failed lifecycle operation may leave the component inactive
            // or partially restarted. Do not let the worker resume it.
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            Err(error)
        }
    }
}

#[cfg(feature = "vst3-child")]
fn restart_vst3_component_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
    transport: &SandboxTransport,
) -> Result<(), SandboxError> {
    pause_vst3_worker(transport)?;
    finish_vst3_control_operation_while_paused(transport, || {
        editor_host
            .restart_component()
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        publish_vst3_latency(transport, editor_host.latency_samples());
        Ok(())
    })
}

#[cfg(all(test, feature = "vst3-child"))]
mod vst3_control_reset_tests {
    use super::*;

    fn spawn_pausing_worker(
        path: PathBuf,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let observer = SandboxTransport::open_observer(path).expect("open transport observer");
            let flags = observer.restart_component_flags();
            loop {
                let current = flags.load(Ordering::Acquire);
                if current & RESTART_PAUSE_REQUEST != 0 {
                    flags.fetch_or(RESTART_PAUSED, Ordering::AcqRel);
                    while flags.load(Ordering::Acquire) & RESTART_PAUSE_REQUEST != 0 {
                        if stop.load(Ordering::Acquire)
                            || observer.health().load(Ordering::Acquire) == HEALTH_CRASHED
                        {
                            return;
                        }
                        std::thread::yield_now();
                    }
                    flags.fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
                }
                if stop.load(Ordering::Acquire) {
                    return;
                }
                std::thread::yield_now();
            }
        })
    }

    fn pause_test_worker(transport: &SandboxTransport) {
        transport
            .restart_component_flags()
            .fetch_or(RESTART_PAUSE_REQUEST, Ordering::AcqRel);
        let deadline = Instant::now() + Duration::from_secs(2);
        while transport.restart_component_flags().load(Ordering::Acquire) & RESTART_PAUSED == 0 {
            assert!(
                Instant::now() < deadline,
                "worker did not acknowledge pause"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn control_reset_runs_after_worker_pause_on_calling_thread() {
        let transport = SandboxTransport::create(0).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = spawn_pausing_worker(transport.path().to_owned(), stop.clone());
        let control_thread = std::thread::current().id();
        let control_flags = transport.restart_component_flags();
        pause_test_worker(&transport);

        finish_vst3_control_operation_while_paused(&transport, || {
            assert_eq!(std::thread::current().id(), control_thread);
            assert_ne!(control_flags.load(Ordering::Acquire) & RESTART_PAUSED, 0);
            Ok(())
        })
        .unwrap();

        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        assert_eq!(
            control_flags.load(Ordering::Acquire) & (RESTART_PAUSE_REQUEST | RESTART_PAUSED),
            0
        );
    }

    #[test]
    fn failed_control_reset_crashes_child_without_resuming_worker() {
        let transport = SandboxTransport::create(0).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = spawn_pausing_worker(transport.path().to_owned(), stop.clone());
        let flags = transport.restart_component_flags();
        pause_test_worker(&transport);

        let result = finish_vst3_control_operation_while_paused(&transport, || {
            Err(SandboxError::SharedMemory("restart failed".to_owned()))
        });
        assert!(result.is_err());
        assert_eq!(transport.health().load(Ordering::Acquire), HEALTH_CRASHED);
        assert_ne!(flags.load(Ordering::Acquire) & RESTART_PAUSE_REQUEST, 0);
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
    }
}

#[cfg(feature = "vst3-child")]
const VST3_RESTART_LATENCY_CHANGED: u32 = 1 << 3;

#[cfg(feature = "vst3-child")]
fn publish_vst3_latency(transport: &SandboxTransport, raw_latency: u32) {
    let is_clamped = raw_latency > MAX_SANDBOX_LATENCY_SAMPLES as u32;
    transport.child_delay_samples().store(
        raw_latency.min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
        Ordering::Release,
    );
    transport
        .latency_clamped()
        .store(u32::from(is_clamped), Ordering::Release);
    transport
        .raw_latency_samples()
        .store(raw_latency, Ordering::Release);
}

#[cfg(feature = "vst3-child")]
fn service_vst3_parameter_changes_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
) -> Result<(), SandboxError> {
    editor_host
        .drain_processor_parameter_changes()
        .map(|_| ())
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
}

#[cfg(feature = "vst3-child")]
fn service_vst3_restart_on_main(
    editor_host: &float_vst3::Vst3EditorHost,
    transport: &SandboxTransport,
) -> Result<(), SandboxError> {
    let flags = transport.restart_component_flags().load(Ordering::Acquire);
    if flags & VST3_RESTART_LATENCY_CHANGED == 0 || flags & RESTART_PAUSE_REQUEST != 0 {
        return Ok(());
    }
    let diagnostic_id = sandbox_diagnostics_enabled().then(next_sandbox_diagnostic_id);
    let started_at = diagnostic_id.map(|_| Instant::now());
    let started_epoch_ms = diagnostic_id.map(|_| diagnostic_epoch_millis());
    let pid = std::process::id();
    let old_latency = if diagnostic_id.is_some() {
        transport.raw_latency_samples().load(Ordering::Acquire)
    } else {
        0
    };
    if let Some(event_id) = diagnostic_id {
        eprintln!(
            "float_sandbox_diag event={} op=vst3_restart phase=start epoch_ms={} pid={} flags={} old_raw_latency={}",
            event_id,
            started_epoch_ms.unwrap_or_default(),
            pid,
            flags & VST3_RESTART_PLUGIN_MASK,
            old_latency,
        );
    }
    let pause_started = diagnostic_id.map(|_| Instant::now());
    if let Err(error) = pause_vst3_worker(transport) {
        if let (Some(event_id), Some(started_at), Some(pause_started)) =
            (diagnostic_id, started_at, pause_started)
        {
            eprintln!(
                "float_sandbox_diag event={} op=vst3_restart phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pause_ms={} cycle_ms=0 pid={} flags={} old_raw_latency={} new_raw_latency={} result=pause_error",
                event_id,
                started_epoch_ms.unwrap_or_default(),
                diagnostic_epoch_millis(),
                started_at.elapsed().as_millis(),
                pause_started.elapsed().as_millis(),
                pid,
                flags & VST3_RESTART_PLUGIN_MASK,
                old_latency,
                transport.raw_latency_samples().load(Ordering::Acquire),
            );
        }
        return Err(error);
    }
    let pause_ms = pause_started.map_or(0, |started| started.elapsed().as_millis());
    // Consume only the request observed above. A callback raised during the
    // control-thread restart remains pending for the next main-loop turn.
    transport
        .restart_component_flags()
        .fetch_and(!VST3_RESTART_LATENCY_CHANGED, Ordering::AcqRel);
    let cycle_started = diagnostic_id.map(|_| Instant::now());
    let result = editor_host
        .restart_component()
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))
        .map(|_| {
            publish_vst3_latency(transport, editor_host.latency_samples());
        });
    let cycle_ms = cycle_started.map_or(0, |started| started.elapsed().as_millis());
    resume_vst3_worker(transport);
    if let (Some(event_id), Some(started_at)) = (diagnostic_id, started_at) {
        eprintln!(
            "float_sandbox_diag event={} op=vst3_restart phase=end start_epoch_ms={} end_epoch_ms={} elapsed_ms={} pause_ms={} cycle_ms={} pid={} flags={} old_raw_latency={} new_raw_latency={} result={}",
            event_id,
            started_epoch_ms.unwrap_or_default(),
            diagnostic_epoch_millis(),
            started_at.elapsed().as_millis(),
            pause_ms,
            cycle_ms,
            pid,
            flags & VST3_RESTART_PLUGIN_MASK,
            old_latency,
            transport.raw_latency_samples().load(Ordering::Acquire),
            if result.is_ok() {
                "ok"
            } else {
                "restart_error"
            },
        );
    }
    result
}

#[cfg(feature = "vst3-child")]
fn detach_view_before_window_drop(
    attached: &mut bool,
    detach_view: impl FnOnce(),
    drop_window: impl FnOnce(),
) {
    if *attached {
        // Clear first so reentrant close handling cannot issue a second removed().
        *attached = false;
        detach_view();
    }
    drop_window();
}

#[cfg(any(
    all(feature = "vst3-child", any(target_os = "macos", windows)),
    all(test, feature = "vst3-child")
))]
fn finish_vst3_view_attach(
    attached: &mut bool,
    result: Result<(), float_vst3::Vst3Error>,
    detach_view: impl FnOnce(),
    clear_frame: impl FnOnce(),
) -> Result<(), float_vst3::Vst3Error> {
    match result {
        Ok(()) => {
            *attached = true;
            Ok(())
        }
        Err(error @ float_vst3::Vst3Error::UnsupportedEditorPlatform { .. }) => {
            // Platform preflight rejected the view before attached() ran. Drop
            // the IPlugFrame reference without sending an unmatched removed().
            clear_frame();
            Err(error)
        }
        Err(error) => {
            // Preserve the existing cleanup for a plug-in that was actually
            // asked to attach and then rejected the host view.
            *attached = true;
            detach_view_before_window_drop(attached, detach_view, || {});
            Err(error)
        }
    }
}

/// Tracks whether an IPlugView is attached to its child-owned native content view.
#[cfg(feature = "vst3-child")]
struct AttachedVst3View {
    view: float_vst3::Vst3View,
    attached: bool,
    #[cfg(windows)]
    native_window: *mut std::ffi::c_void,
}

#[cfg(feature = "vst3-child")]
impl AttachedVst3View {
    fn new(view: float_vst3::Vst3View) -> Self {
        Self {
            view,
            attached: false,
            #[cfg(windows)]
            native_window: std::ptr::null_mut(),
        }
    }

    #[cfg(windows)]
    fn create_windows_content(
        &self,
        width: i32,
        height: i32,
    ) -> Result<(*mut std::ffi::c_void, i32, i32), native_editor::NativeEditorError> {
        use native_editor::{EditorDpiMode, NativeEditor};
        // A hidden PMv2 parent identifies the actual initial monitor, rather
        // than assuming the system/primary monitor's DPI. No view is attached yet.
        let content = NativeEditor::create_content(width, height)?;
        let _probe_dpi = NativeEditor::dpi_scope_raw(content);
        let scale = NativeEditor::scale_factor_raw(content);
        let accepted = matches!(self.view.try_set_content_scale_factor(scale), Ok(true));
        let mode = EditorDpiMode::from_scale_acknowledgement(accepted);
        if mode == EditorDpiMode::PerMonitor {
            let (width, height) = self.view.size().unwrap_or((width, height));
            Ok((content, width, height))
        } else {
            NativeEditor::destroy_content(content);
            // A rejecting view may have partially applied the request. Restore
            // 1.0 before attaching in the 96-DPI context; never double-scale.
            let content = NativeEditor::create_content_with_dpi_mode(width, height, mode)?;
            let _dpi = NativeEditor::dpi_scope_raw(content);
            let _ = self.view.set_content_scale_factor(1.0);
            let (width, height) = self.view.size().unwrap_or((width, height));
            Ok((content, width, height))
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    fn attach_to_native_view(
        &mut self,
        native_view: *mut std::ffi::c_void,
        frame_context: *mut std::ffi::c_void,
    ) -> Result<(), float_vst3::Vst3Error> {
        #[cfg(windows)]
        let _dpi = native_editor::NativeEditor::dpi_scope_raw(frame_context);
        #[cfg(windows)]
        {
            self.native_window = frame_context;
        }
        // SAFETY: the window stays alive through `removed`; the frame is
        // deactivated there, and the callback rejects non-UI threads.
        unsafe {
            self.view
                .set_native_frame(frame_context, float_native_vst3_resize_window)?;
        }
        #[cfg(windows)]
        {
            let scale = native_editor::NativeEditor::scale_factor_raw(frame_context);
            let _ = self.view.set_content_scale_factor(scale);
        }
        let view = &self.view;
        finish_vst3_view_attach(
            &mut self.attached,
            view.attached_to_native_view(native_view),
            || {
                let _ = view.removed();
            },
            || {
                let _ = view.clear_native_frame();
            },
        )?;
        // Yamaha and other views finalize their scaled size only after attach.
        // Bitmap-hosted views receive 1.0 because Windows owns their stretching.
        #[cfg(windows)]
        {
            let scale = native_editor::NativeEditor::scale_factor_raw(frame_context);
            let _ = self.view.set_content_scale_factor(scale);
        }
        Ok(())
    }

    fn close_before_window_drop(&mut self, drop_window: impl FnOnce()) {
        #[cfg(windows)]
        let _dpi = (!self.native_window.is_null())
            .then(|| native_editor::NativeEditor::dpi_scope_raw(self.native_window));
        let view = &self.view;
        detach_view_before_window_drop(
            &mut self.attached,
            || {
                let _ = view.removed();
            },
            drop_window,
        );
        #[cfg(windows)]
        {
            self.native_window = std::ptr::null_mut();
        }
    }

    fn detach(&mut self) {
        self.close_before_window_drop(|| {});
    }
}

#[cfg(feature = "vst3-child")]
impl std::ops::Deref for AttachedVst3View {
    type Target = float_vst3::Vst3View;

    fn deref(&self) -> &Self::Target {
        &self.view
    }
}

#[cfg(feature = "vst3-child")]
impl Drop for AttachedVst3View {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(all(test, feature = "vst3-child"))]
mod vst3_native_view_lifecycle_tests {
    use super::*;

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn broken_vst3_response_pipe_still_stops_and_joins_the_worker() {
        const CHILD_SHM: &str = "FLOAT_VST3_BROKEN_RESPONSE_CHILD_SHM";
        const TEST: &str = "vst3_native_view_lifecycle_tests::broken_vst3_response_pipe_still_stops_and_joins_the_worker";
        let Some(bundle) =
            float_vst3::sdk_bundle_or_skip("AGain", float_vst3::discover_again_bundle())
        else {
            return;
        };
        if let Some(path) = std::env::var_os(CHILD_SHM) {
            assert!(matches!(
                run_vst3_audio_child_with_options(
                    PathBuf::from(path),
                    bundle,
                    None,
                    SandboxPrepareOptions::default()
                ),
                Err(SandboxError::Io(_))
            ));
            return;
        }

        let transport = SandboxTransport::create(0).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD_SHM, transport.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        contain_child(&child);
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(line)) = read_bounded_line(&mut reader) {
                if line.starts_with("ready ") {
                    // Closing the only reader makes the next response fail.
                    drop(reader);
                    let _ = ready_tx.send(());
                    break;
                }
            }
        });
        if ready_rx.recv_timeout(SANDBOX_STARTUP_TIMEOUT).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            reader.join().unwrap();
            panic!("isolated VST3 child did not become ready");
        }
        reader.join().unwrap();
        writeln!(stdin, "probe_broken_pipe").unwrap();
        stdin.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("VST3 worker did not exit after response-pipe failure");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(status.success(), "isolated child failed: {status}");
        assert_eq!(
            transport.health().load(Ordering::Acquire),
            HEALTH_INTENTIONALLY_CLOSED,
            "response failure skipped the shared worker cleanup"
        );
    }

    #[test]
    fn shutdown_detaches_once_before_the_native_window_is_dropped() {
        let mut attached = true;
        let events = std::cell::RefCell::new(Vec::new());
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("window_drop"),
        );
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("duplicate_removed"),
            || events.borrow_mut().push("second_window_drop"),
        );

        assert_eq!(
            *events.borrow(),
            ["removed", "window_drop", "second_window_drop"]
        );
        assert!(!attached);
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn unsupported_view_releases_frame_without_unmatched_removed() {
        let mut attached = false;
        let events = std::cell::RefCell::new(Vec::new());
        let result = finish_vst3_view_attach(
            &mut attached,
            Err(float_vst3::Vst3Error::UnsupportedEditorPlatform {
                platform: "NSView".to_owned(),
            }),
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("frame_release"),
        );
        assert!(matches!(
            result,
            Err(float_vst3::Vst3Error::UnsupportedEditorPlatform { .. })
        ));
        assert_eq!(*events.borrow(), ["frame_release"]);
        assert!(!attached);
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn successful_and_rejected_attach_keep_the_existing_removal_lifecycle() {
        let mut attached = false;
        let events = std::cell::RefCell::new(Vec::new());
        assert!(finish_vst3_view_attach(&mut attached, Ok(()), || {}, || {}).is_ok());
        assert!(attached);
        detach_view_before_window_drop(
            &mut attached,
            || events.borrow_mut().push("removed"),
            || events.borrow_mut().push("window_drop"),
        );
        assert_eq!(*events.borrow(), ["removed", "window_drop"]);

        let mut attached = false;
        let result = finish_vst3_view_attach(
            &mut attached,
            Err(float_vst3::Vst3Error::Runtime {
                reason: "attach rejected".to_owned(),
            }),
            || events.borrow_mut().push("attach_rejection_cleanup"),
            || events.borrow_mut().push("unexpected_frame_only_cleanup"),
        );
        assert!(result.is_err());
        assert!(!attached);
        assert_eq!(
            *events.borrow(),
            ["removed", "window_drop", "attach_rejection_cleanup"]
        );
    }
}

/// Runs an SDK-backed VST3 audio child with explicit project preparation settings.
#[cfg(feature = "vst3-child")]
pub fn run_vst3_audio_child_with_options(
    path: impl AsRef<Path>,
    bundle: impl AsRef<Path>,
    class_id: Option<&str>,
    options: SandboxPrepareOptions,
) -> Result<(), SandboxError> {
    #[cfg(any(target_os = "macos", windows))]
    native_editor::NativeEditor::prepare_appkit();
    let options = options.validated()?;
    let path = path.as_ref().to_path_buf();
    let transport = Box::pin(SandboxTransport::open(&path)?);
    let observer = SandboxTransport::open_observer(&path)?;
    // Sample players such as Kontakt 8 log to stdout while restoring state; the
    // parent must never read those lines as protocol responses.
    #[cfg(any(target_os = "macos", windows))]
    let mut protocol_stdout = separate_plugin_stdout()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut protocol_stdout = std::io::stdout();
    transport
        .restart_component_flags()
        .store(0, Ordering::Release);
    let restart_flags_ptr = transport.restart_component_flags() as *const AtomicU32 as *mut u32;
    let mut processor = float_vst3::Vst3Processor::load_class_with_process_mode(
        bundle.as_ref(),
        class_id,
        options.sample_rate,
        options.max_block_frames as i32,
        restart_flags_ptr,
        match options.vst3_process_mode {
            Vst3ProcessMode::Realtime => float_vst3::Vst3ProcessMode::Realtime,
            Vst3ProcessMode::Offline => float_vst3::Vst3ProcessMode::Offline,
        },
    )
    .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    #[cfg(any(target_os = "macos", windows))]
    native_editor::NativeEditor::prepare_appkit();
    processor.set_editor_event_sink(
        transport.as_ref().get_ref() as *const SandboxTransport as *mut std::ffi::c_void,
        Some(native_editor_event_callback),
    );
    let editor_host = processor.editor_host();
    let mut params = Vec::new();
    for index in 0..processor.parameter_count() {
        if let Some(info) = processor.parameter_info(index) {
            let name = unsafe { std::ffi::CStr::from_ptr(info.name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            let unit = unsafe { std::ffi::CStr::from_ptr(info.units.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            params.push(SandboxParameterInfo {
                id: info.id,
                name,
                step_count: info.step_count,
                default_value: info.default_value,
                default_plain: info.default_value,
                unit: if unit.is_empty() {
                    "normalized".to_owned()
                } else {
                    unit
                },
                min_plain: 0.0,
                max_plain: 1.0,
            });
        }
    }
    #[cfg(any(target_os = "macos", windows))]
    let (view_width, view_height) = (640, 480);
    let msg = ReadyMessage {
        latency: processor.latency_samples(),
        parameters: params,
        bus_inputs: vst3_ready_bus_descriptors(&processor, SandboxBusDirection::Input),
        bus_outputs: vst3_ready_bus_descriptors(&processor, SandboxBusDirection::Output),
        accepts_midi: processor.event_input_bus_count() > 0,
        is_instrument: processor.audio_input_bus_count() == 0,
        offline_rendering_enabled: (options.vst3_process_mode == Vst3ProcessMode::Offline)
            .then_some(true),
    };
    writeln!(
        protocol_stdout,
        "ready {}",
        serde_json::to_string(&msg).unwrap()
    )?;
    protocol_stdout.flush()?;
    let (worker_tx, worker_rx) = std::sync::mpsc::sync_channel(8);
    let worker_path = observer.path().to_path_buf();
    let worker = std::thread::spawn(move || {
        let result = run_vst3_processor_worker(transport, processor, worker_rx);
        if let Err(error) = &result {
            eprintln!("float-plugin-host: processor worker stopped: {error}");
        }
        if result.is_err()
            && let Ok(observer) = SandboxTransport::open_observer(&worker_path)
        {
            mark_crashed_unless_intentionally_closed(observer.health());
        }
        result
    });
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<String>(64);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    // The one VST3 view/window pair is parked while the UI is closed. At child
    // shutdown, this declaration/drop order detaches the view before its parent.
    let mut active_editor: Option<native_editor::NativeEditor> = None;
    let mut active_view: Option<AttachedVst3View> = None;
    let mut editor_visible = false;
    let mut parent = ParentWatch::new();
    let mut protocol_error = None;
    while child_process_health_allows_work(observer.health().load(Ordering::Acquire)) {
        let loop_started = Instant::now();
        let mut stage_timings = Vst3EditorStageTimings::default();
        #[cfg(target_os = "macos")]
        {
            let started = Instant::now();
            native_editor::NativeEditor::maintain_accessory_policy();
            if sandbox_diagnostics_enabled() {
                stage_timings.accessory_policy = started.elapsed();
            }
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let started = Instant::now();
            native_editor::NativeEditor::pump_main_run_loop();
            if sandbox_diagnostics_enabled() {
                stage_timings.main_run_loop = started.elapsed();
            }
        }
        if parent.parent_is_gone() {
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        if worker.is_finished() {
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        // The controller is independent of the optional native view. Drain
        // before view creation and after close so host notifications remain
        // available to SDK control and latency tests.
        let restart_started = Instant::now();
        let restart_result = service_vst3_restart_on_main(&editor_host, &observer);
        if sandbox_diagnostics_enabled() {
            stage_timings.restart_service = restart_started.elapsed();
        }
        let parameter_service_started = Instant::now();
        let service_result =
            restart_result.and_then(|()| service_vst3_parameter_changes_on_main(&editor_host));
        if sandbox_diagnostics_enabled() {
            stage_timings.parameter_service = parameter_service_started.elapsed();
        }
        if let Err(error) = service_result {
            eprintln!("float-plugin-host: VST3 control service failed: {error}");
            mark_crashed_unless_intentionally_closed(observer.health());
            break;
        }
        #[cfg(any(target_os = "macos", windows))]
        if active_editor.is_some() && editor_visible {
            let editor_events_started = Instant::now();
            native_editor::NativeEditor::pump_events();
            publish_native_transport_toggles(&observer);
            if active_editor
                .as_ref()
                .is_some_and(|editor| editor.status().is_none())
            {
                if let Some(editor) = active_editor.as_ref() {
                    let _ = editor.hide();
                }
                editor_visible = false;
                let _ = worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
            }
            if sandbox_diagnostics_enabled() {
                stage_timings.editor_events = editor_events_started.elapsed();
            }
        }
        let command_wait_started = Instant::now();
        if let Ok(command) = recv_vst3_command(&cmd_rx, Duration::from_millis(10)) {
            if sandbox_diagnostics_enabled() {
                stage_timings.loop_prefix = loop_started.elapsed();
                stage_timings.command_wait = command_wait_started.elapsed();
            }
            let command = command.trim();
            let mut parts = command.splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let is_editor_operation =
                matches!(action, "editor_open" | "editor_close") && sandbox_diagnostics_enabled();
            let diagnostic_id = is_editor_operation.then(next_sandbox_diagnostic_id);
            let operation_started = Instant::now();
            let response = match action {
                "quit" => {
                    observer
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    if let Some(view) = active_view.as_mut() {
                        view.close_before_window_drop(|| {
                            let _closed_window = active_editor.take();
                        });
                    } else {
                        active_editor = None;
                    }
                    drop(active_view.take());
                    editor_visible = false;
                    worker_request(&worker_tx, PluginWorkerCommand::Quit)
                }
                "reset" => restart_vst3_component_on_main(&editor_host, &observer)
                    .map_or_else(|error| format!("error {error}"), |_| "ok".to_owned()),
                "save" => match pause_vst3_worker(&observer) {
                    Ok(()) => {
                        let result = editor_host
                            .component_state()
                            .map_err(|error| error.to_string())
                            .and_then(|state| {
                                std::fs::write(arg, state).map_err(|error| error.to_string())
                            });
                        resume_vst3_worker(&observer);
                        result.map_or_else(|error| format!("error {error}"), |_| "ok".to_owned())
                    }
                    Err(_) => "error worker_quiesce_timeout".to_owned(),
                },
                "load" => match std::fs::read(arg) {
                    Ok(state) => match pause_vst3_worker(&observer) {
                        Ok(()) => {
                            let result = match editor_host.set_component_state(&state) {
                                Err(error) => Err(error.to_string()),
                                Ok(()) => {
                                    match editor_host.set_controller_component_state(&state) {
                                        Ok(()) => Ok("ok"),
                                        Err(_) => Ok("ok controller_state_rejected"),
                                    }
                                }
                            };
                            resume_vst3_worker(&observer);
                            result.map_or_else(|error| format!("error {error}"), str::to_owned)
                        }
                        Err(_) => "error worker_quiesce_timeout".to_owned(),
                    },
                    Err(error) => format!("error {error}"),
                },
                "param" => arg.parse().map_or_else(
                    |_| "error invalid_parameter".to_owned(),
                    |id| worker_request(&worker_tx, |tx| PluginWorkerCommand::Parameter(id, tx)),
                ),
                "editor_restore" => {
                    let mut values = arg.split_whitespace();
                    match (
                        values.next().and_then(|v| v.parse::<u32>().ok()),
                        values.next().and_then(|v| v.parse::<f64>().ok()),
                    ) {
                        (Some(id), Some(value)) if value.is_finite() => {
                            match editor_host.restore_parameter_normalized(id, value) {
                                Ok(()) => worker_request(&worker_tx, |tx| {
                                    PluginWorkerCommand::RestoreProcessor(id, value, tx)
                                }),
                                Err(_) => "error restore_failed".to_owned(),
                            }
                        }
                        _ => "error invalid_parameter".to_owned(),
                    }
                }
                "view_create" => {
                    if active_view.is_none() {
                        active_view = editor_host.create_view().map(AttachedVst3View::new);
                    }
                    active_view
                        .as_ref()
                        .and_then(|view| view.size().ok())
                        .map(|(width, height)| format!("ok {width} {height}"))
                        .unwrap_or_else(|| "error not_supported".to_owned())
                }
                "editor_open" => {
                    if let Some(editor) = active_editor.as_ref() {
                        if editor_visible {
                            "error already_open".to_owned()
                        } else {
                            let started = Instant::now();
                            let shown = editor.show().is_ok();
                            if is_editor_operation {
                                stage_timings.show = started.elapsed();
                            }
                            if shown {
                                editor_visible = true;
                                #[cfg(windows)]
                                let size = editor.status();
                                #[cfg(not(windows))]
                                let size = active_view.as_ref().and_then(|view| view.size().ok());
                                size.map_or_else(
                                    || "error open_failed".to_owned(),
                                    |(width, height)| format!("ok {width} {height}"),
                                )
                            } else {
                                "error open_failed".to_owned()
                            }
                        }
                    } else {
                        #[cfg(any(target_os = "macos", windows))]
                        let view_setup_started = Instant::now();
                        if active_view.is_none() {
                            active_view = editor_host.create_view().map(AttachedVst3View::new);
                        }
                        if active_view.is_none() {
                            "error no_view".to_owned()
                        } else {
                            #[cfg(any(target_os = "macos", windows))]
                            {
                                let view = active_view.as_mut().expect("view was created above");
                                let (width, height) =
                                    view.size().unwrap_or((view_width, view_height));
                                #[cfg(windows)]
                                let (width, height, resizable) = if view.can_resize() {
                                    let (width, height) = view
                                        .constrain_size(width, height)
                                        .unwrap_or((width, height));
                                    (width, height, true)
                                } else {
                                    (width, height, false)
                                };
                                if is_editor_operation {
                                    stage_timings.view_setup = view_setup_started.elapsed();
                                }
                                let mut opened = None;
                                let window_setup_started = Instant::now();
                                #[cfg(target_os = "macos")]
                                let content_setup =
                                    native_editor::NativeEditor::create_content(width, height)
                                        .map(|content| (content, width, height));
                                #[cfg(windows)]
                                let content_setup = view.create_windows_content(width, height);
                                if let Ok((content, width, height)) = content_setup {
                                    #[cfg(target_os = "macos")]
                                    let editor =
                                        native_editor::NativeEditor::open_hidden_with_resize_callback(
                                            content,
                                            width,
                                            height,
                                            arg,
                                            view.as_raw(),
                                            Some(float_native_vst3_resize),
                                        );
                                    #[cfg(windows)]
                                    let editor =
                                        native_editor::NativeEditor::open_hidden_with_callbacks(
                                            content,
                                            width,
                                            height,
                                            arg,
                                            resizable,
                                            view.as_raw(),
                                            Some(float_native_vst3_resize),
                                            resizable.then_some(float_native_vst3_constrain),
                                            Some(float_native_vst3_scale),
                                        );
                                    if is_editor_operation {
                                        stage_timings.window_setup = window_setup_started.elapsed();
                                    }
                                    if let Ok(editor) = editor {
                                        let attach_started = Instant::now();
                                        let attached = view
                                            .attach_to_native_view(content, editor.raw_handle())
                                            .is_ok();
                                        if is_editor_operation {
                                            stage_timings.frame_attach = attach_started.elapsed();
                                        }
                                        if attached {
                                            // Let any Metal-layer setup posted during `attached`
                                            // reach the main run loop before the window is shown.
                                            let pump_started = Instant::now();
                                            native_editor::NativeEditor::pump_main_run_loop();
                                            if is_editor_operation {
                                                stage_timings.attached_run_loop =
                                                    pump_started.elapsed();
                                            }
                                            let show_started = Instant::now();
                                            if editor.show().is_ok() {
                                                if is_editor_operation {
                                                    stage_timings.show = show_started.elapsed();
                                                }
                                                editor_visible = true;
                                                #[cfg(windows)]
                                                let (width, height) =
                                                    editor.status().unwrap_or((width, height));
                                                opened = Some((editor, width, height));
                                            } else {
                                                if is_editor_operation {
                                                    stage_timings.show = show_started.elapsed();
                                                }
                                                view.detach();
                                            }
                                        } else {
                                            view.detach();
                                        }
                                    }
                                }
                                match opened {
                                    Some((editor, width, height)) => {
                                        active_editor = Some(editor);
                                        format!("ok {width} {height}")
                                    }
                                    None => {
                                        active_view.take();
                                        "error open_failed".to_owned()
                                    }
                                }
                            }
                            #[cfg(not(any(target_os = "macos", windows)))]
                            {
                                let _ = arg;
                                active_view.take();
                                "error unavailable".to_owned()
                            }
                        }
                    }
                }
                "editor_focus" => active_editor
                    .as_ref()
                    .filter(|_| editor_visible)
                    .map(native_editor::NativeEditor::focus)
                    .map_or_else(
                        || "error no_editor".to_owned(),
                        |r| r.map_or_else(|_| "error focus_failed".to_owned(), |_| "ok".to_owned()),
                    ),
                "editor_resize" => {
                    let mut values = arg.split_whitespace();
                    let width = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let height = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    match (active_view.as_ref(), active_editor.as_ref()) {
                        (Some(_view), Some(editor))
                            if editor_visible && editor.resize(width, height).is_ok() =>
                        {
                            "ok".to_owned()
                        }
                        _ => "error resize_failed".to_owned(),
                    }
                }
                "editor_snapshot" | "editor_input" => {
                    native_computer::command(action, arg, active_editor.as_ref())
                }
                "editor_status" => active_editor
                    .as_ref()
                    .filter(|_| editor_visible)
                    .and_then(native_editor::NativeEditor::status)
                    .map_or_else(|| "closed".to_owned(), |(w, h)| format!("open {w} {h}")),
                "editor_policy" => native_editor::NativeEditor::activation_policy().map_or_else(
                    || "error unavailable".to_owned(),
                    |policy| format!("ok {policy}"),
                ),
                "editor_close" => {
                    if let Some(editor) = active_editor.as_ref() {
                        let hide_started = Instant::now();
                        let hidden = editor.hide().is_ok();
                        if is_editor_operation {
                            stage_timings.hide = hide_started.elapsed();
                        }
                        if !hidden {
                            "error editor_hide_failed".to_owned()
                        } else {
                            editor_visible = false;
                            let boundary_started = Instant::now();
                            let boundary =
                                worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
                            if is_editor_operation {
                                stage_timings.close_boundary = boundary_started.elapsed();
                            }
                            if boundary == "ok" {
                                "ok".to_owned()
                            } else {
                                "error editor_close_boundary".to_owned()
                            }
                        }
                    } else {
                        editor_visible = false;
                        let boundary_started = Instant::now();
                        let boundary =
                            worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
                        if is_editor_operation {
                            stage_timings.close_boundary = boundary_started.elapsed();
                        }
                        if boundary == "ok" {
                            "ok".to_owned()
                        } else {
                            "error editor_close_boundary".to_owned()
                        }
                    }
                }
                _ => "error unsupported_command".to_owned(),
            };
            // A broken response pipe must use the same main-thread teardown
            // as quit. Returning early would detach the JoinHandle and leave
            // the processing worker holding the final native owner.
            if let Err(error) =
                writeln!(protocol_stdout, "{response}").and_then(|()| protocol_stdout.flush())
            {
                protocol_error = Some(error);
                break;
            }
            if let Some(event_id) = diagnostic_id {
                let result = if response == "ok" || response.starts_with("ok ") {
                    "ok"
                } else {
                    "error"
                };
                eprintln!(
                    "float_sandbox_diag event={} op=vst3_editor phase=end action={} elapsed_ms={:.3} loop_prefix_ms={:.3} accessory_ms={:.3} run_loop_ms={:.3} restart_service_ms={:.3} parameter_service_ms={:.3} editor_events_ms={:.3} command_wait_ms={:.3} view_setup_ms={:.3} window_setup_ms={:.3} frame_attach_ms={:.3} attached_run_loop_ms={:.3} show_ms={:.3} hide_ms={:.3} close_boundary_ms={:.3} result={}",
                    event_id,
                    action,
                    diagnostic_ms(operation_started.elapsed()),
                    diagnostic_ms(stage_timings.loop_prefix),
                    diagnostic_ms(stage_timings.accessory_policy),
                    diagnostic_ms(stage_timings.main_run_loop),
                    diagnostic_ms(stage_timings.restart_service),
                    diagnostic_ms(stage_timings.parameter_service),
                    diagnostic_ms(stage_timings.editor_events),
                    diagnostic_ms(stage_timings.command_wait),
                    diagnostic_ms(stage_timings.view_setup),
                    diagnostic_ms(stage_timings.window_setup),
                    diagnostic_ms(stage_timings.frame_attach),
                    diagnostic_ms(stage_timings.attached_run_loop),
                    diagnostic_ms(stage_timings.show),
                    diagnostic_ms(stage_timings.hide),
                    diagnostic_ms(stage_timings.close_boundary),
                    result,
                );
            }
            if action == "quit" {
                break;
            }
        }
    }
    if let Some(view) = active_view.as_mut() {
        view.close_before_window_drop(|| {
            let _closed_window = active_editor.take();
        });
    } else {
        let _closed_window = active_editor.take();
    }
    // Release IPlugView while the controller handle is still retained by
    // editor_host, then join the worker that owns Vst3Processor.
    drop(active_view.take());
    if observer.health().load(Ordering::Acquire) == HEALTH_AVAILABLE {
        observer
            .health()
            .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    }
    drop(worker_tx);
    let _ = worker.join();
    // Keep the final native owner on the creating thread through worker join.
    // IConnectionPoint disconnect and controller terminate are UI-thread calls,
    // including for headless instances that never created an editor view.
    drop(editor_host);
    protocol_error.map_or(Ok(()), |error| Err(error.into()))
}

/// Runs an AUv2 AudioComponent audio child loop.
#[cfg(feature = "au-child")]
pub fn run_au_audio_child(path: impl AsRef<Path>, component_id: &str) -> Result<(), SandboxError> {
    run_au_audio_child_with_options(path, component_id, SandboxPrepareOptions::default())
}

#[cfg(feature = "au-child")]
fn run_au_processor_worker(
    transport: Pin<Box<SandboxTransport>>,
    mut processor: float_au::AuProcessor,
    command_rx: std::sync::mpsc::Receiver<PluginWorkerCommand>,
) -> Result<(), SandboxError> {
    let _scheduling = AudioWorkerScheduling::enter_pro_audio();
    let mut last_sequence = 0_u64;
    let mut events = Box::new(InputEventCollector::new());
    let bus_descriptor = processor.audio_bus_descriptor();
    let mut bus_input_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_input_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_left = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut bus_output_right = [[0.0_f32; MAX_SANDBOX_BLOCK_FRAMES]; MAX_AUDIO_BUSES];
    let mut last_heartbeat = Instant::now();
    let mut idle = IdleBackoff::new();
    let mut parent = ParentWatch::new();
    while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
        if parent.parent_is_gone() {
            transport.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        while let Ok(command) = command_rx.try_recv() {
            match command {
                PluginWorkerCommand::Save(path, response) => {
                    let result = processor
                        .state()
                        .map_err(|error| error.to_string())
                        .and_then(|state| {
                            std::fs::write(path, state).map_err(|error| error.to_string())
                        });
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::Load(path, response) => {
                    let result = std::fs::read(path)
                        .map_err(|error| error.to_string())
                        .and_then(|state| {
                            processor
                                .set_state(&state)
                                .map_err(|error| error.to_string())
                        });
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::Parameter(id, response) => {
                    let result = processor.parameter(id).map_err(|error| error.to_string());
                    let _ = response.send(match result {
                        Ok(value) => format!("ok {value}"),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::RestoreProcessor(id, value, response) => {
                    let result = processor
                        .set_parameter(id, value, 0)
                        .map_err(|error| error.to_string());
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::AudioUnitReset(response) => {
                    let result = processor.reset().map_err(|error| error.to_string());
                    let _ = response.send(match result {
                        Ok(()) => "ok".to_owned(),
                        Err(error) => format!("error {error}"),
                    });
                }
                PluginWorkerCommand::WindowClosed => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                }
                PluginWorkerCommand::WindowClosedSync(response) => {
                    transport.push_editor_event(SandboxEditorEvent {
                        kind: SandboxEditorEventKind::WindowClosed,
                        parameter_id: 0,
                        value: 0.0,
                        gesture_id: 0,
                    });
                    let _ = response.send("ok".to_owned());
                }
                PluginWorkerCommand::Quit(response) => {
                    transport
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    let _ = response.send("ok".to_owned());
                    return Ok(());
                }
            }
        }
        if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
            transport
                .heartbeat_sequence()
                .fetch_add(1, Ordering::AcqRel);
            last_heartbeat = Instant::now();
        }
        let sequence = transport.input_sequence().load(Ordering::Acquire);
        if sequence == last_sequence {
            idle.idle();
            continue;
        }
        idle.woke();
        transport.begin_output_block(sequence);
        let frames = transport
            .input_frame_count(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::Acquire)
            .min(MAX_SANDBOX_BLOCK_FRAMES as u32) as usize;
        let input_block = sequence as usize % SANDBOX_RING_BLOCKS;
        let Some(transport_info) = transport.try_read_transport_info(input_block) else {
            // A ring-slot rewrite must not invent a tempo/position for the vendor.
            // Leave this block unpublished; the parent uses its normal underrun path.
            continue;
        };
        processor.set_transport_context(&float_au::AuTransportContext {
            sample_rate: transport_info.sample_rate,
            tempo: transport_info.tempo,
            current_sample: transport_info.project_time_samples as f64,
            current_beat: transport_info.project_time_music,
            bar_start_beat: transport_info.bar_position_music,
            cycle_start_beat: transport_info.cycle_start_music,
            cycle_end_beat: transport_info.cycle_end_music,
            timeline_epoch: transport_info.timeline_epoch,
            time_sig_numerator: transport_info.time_sig_numerator as f32,
            time_sig_denominator: transport_info.time_sig_denominator as u32,
            playing: transport_info.flags & TRANSPORT_FLAG_PLAYING != 0,
            recording: transport_info.flags & TRANSPORT_FLAG_RECORDING != 0,
            cycling: transport_info.flags & TRANSPORT_FLAG_CYCLING != 0,
        });
        // Events of blocks skipped while this worker was behind are replayed
        // first; see `InputEventCollector`.
        let stats = events.collect(&transport, last_sequence, sequence);
        transport.record_input_event_stats(stats);
        for event in events.parameter_events() {
            let _ = processor.set_parameter(
                event.parameter_id,
                event.value,
                event.sample_offset.max(0) as u32,
            );
        }
        for event in events.midi_events() {
            let _ = processor.send_midi_event(
                event.data[0],
                event.data[1],
                event.data[2],
                event.sample_offset,
            );
        }
        for bus in &bus_descriptor.inputs {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.read_bus_input(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &mut bus_input_left[bus.index as usize],
                    &mut bus_input_right[bus.index as usize],
                );
            }
        }
        let mut input_left_iter = bus_input_left.iter();
        let mut input_right_iter = bus_input_right.iter();
        let native_inputs: [float_au::AuInputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.inputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                float_au::AuInputBus {
                    channels,
                    left: bus
                        .is_some_and(|bus| bus.active)
                        .then_some(&input_left_iter.next().expect("fixed bus slot")[..frames]),
                    right: (bus.is_some_and(|bus| bus.active) && channels == 2)
                        .then_some(&input_right_iter.next().expect("fixed bus slot")[..frames]),
                }
            });
        let mut output_left_iter = bus_output_left.iter_mut();
        let mut output_right_iter = bus_output_right.iter_mut();
        let mut native_outputs: [float_au::AuOutputBus<'_>; MAX_AUDIO_BUSES] =
            std::array::from_fn(|index| {
                let bus = bus_descriptor.outputs.get(index);
                let channels = bus.map_or(2, |bus| bus.channels);
                let left = &mut output_left_iter.next().expect("fixed bus slot")[..frames];
                let right = &mut output_right_iter.next().expect("fixed bus slot")[..frames];
                float_au::AuOutputBus {
                    channels,
                    left,
                    right: if channels == 2 {
                        right
                    } else {
                        &mut right[..0]
                    },
                }
            });
        processor
            .process_buses(
                &native_inputs[..bus_descriptor.inputs.len().min(MAX_AUDIO_BUSES)],
                &mut native_outputs[..bus_descriptor.outputs.len().min(MAX_AUDIO_BUSES)],
            )
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        for (bus, output) in bus_descriptor.outputs.iter().zip(native_outputs.iter_mut()) {
            if bus.active && bus.index < MAX_AUDIO_BUSES as u32 {
                transport.write_bus_output(
                    sequence,
                    bus.index as usize,
                    bus.channels,
                    frames,
                    &output.left[..frames],
                    &output.right[..if bus.channels == 2 { frames } else { 0 }],
                );
                if bus.role == float_au::AuBusRole::Main {
                    transport.write_legacy_output_from_bus(
                        sequence,
                        frames,
                        &output.left[..frames],
                        &output.right[..if bus.channels == 2 { frames } else { 0 }],
                    );
                }
            }
        }
        transport.publish_output_block(sequence);
        last_sequence = sequence;
    }
    Ok(())
}

/// Preserves a child-process protocol pipe and redirects vendor stdout to stderr.
///
/// Some plug-ins start helper processes that inherit file descriptor 1 and
/// write logs there. The host supervisor reserves the original stdout pipe for
/// its line-based READY and command responses, so keep a close-on-exec copy for
/// that protocol and redirect plugin-inherited stdout to stderr before loading
/// the component. Call once, before loading any plug-in, in a dedicated child
/// process; this changes that process's global stdout destination.
#[cfg(target_os = "macos")]
pub fn separate_plugin_stdout() -> io::Result<File> {
    use std::os::fd::FromRawFd;

    // SAFETY: `dup` only reads the valid stdout descriptor and returns a new
    // owned descriptor on success. No plugin code has been loaded yet.
    let protocol_fd = unsafe { libc::dup(libc::STDOUT_FILENO) };
    if protocol_fd < 0 {
        return Err(io::Error::last_os_error());
    }

    // Prevent a helper process launched by the AU from keeping the protocol
    // pipe open after the host exits. The descriptor is not shared with any
    // other thread or subprocess before this flag is set.
    // SAFETY: `fcntl` operates on the newly duplicated descriptor above.
    if unsafe { libc::fcntl(protocol_fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        let error = io::Error::last_os_error();
        // SAFETY: this function owns `protocol_fd` and closes it on setup error.
        unsafe { libc::close(protocol_fd) };
        return Err(error);
    }

    // SAFETY: both descriptors are valid process standard streams. This
    // redirects only this isolated AU child; protocol writes use `protocol_fd`.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        let error = io::Error::last_os_error();
        // SAFETY: this function owns `protocol_fd` and closes it on setup error.
        unsafe { libc::close(protocol_fd) };
        return Err(error);
    }

    // SAFETY: `protocol_fd` is a newly duplicated, exclusively owned descriptor.
    Ok(unsafe { File::from_raw_fd(protocol_fd) })
}

/// Windows counterpart of the macOS stdout split.
///
/// The protocol keeps a private, non-inheritable duplicate of the stdout pipe.
/// Both the Win32 standard handle and the C runtime's descriptor 1 are then
/// pointed at stderr, so `printf`/`std::cout` diagnostics from vendor DLLs
/// (Kontakt logs while restoring state) can never be read as READY or as a
/// command response.
#[cfg(windows)]
pub fn separate_plugin_stdout() -> io::Result<File> {
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };

    let protocol = File::from(std::io::stdout().as_handle().try_clone_to_owned()?);
    // SAFETY: GetStdHandle/SetStdHandle take no pointers; this only swaps the
    // process's STD_OUTPUT_HANDLE slot for the stderr handle before any plug-in
    // code is loaded. `_dup2` on the CRT's own descriptors 2 -> 1 is defined
    // for valid descriptors and reports failure through its return value.
    unsafe {
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        if SetStdHandle(STD_OUTPUT_HANDLE, stderr) == 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::dup2(2, 1) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(protocol)
}

/// Runs an AUv2 audio child with explicit project preparation settings.
#[cfg(feature = "au-child")]
pub fn run_au_audio_child_with_options(
    path: impl AsRef<Path>,
    component_id: &str,
    options: SandboxPrepareOptions,
) -> Result<(), SandboxError> {
    #[cfg(target_os = "macos")]
    native_editor::NativeEditor::prepare_appkit();
    let options = options.validated()?;
    let path = path.as_ref().to_path_buf();
    let transport = Box::pin(SandboxTransport::open(&path)?);
    let observer = SandboxTransport::open_observer(&path)?;
    #[cfg(target_os = "macos")]
    let mut protocol_stdout = separate_plugin_stdout()?;
    #[cfg(not(target_os = "macos"))]
    let mut protocol_stdout = std::io::stdout();
    let descriptor = float_au::AuDescriptor::from_stable_id(component_id)
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    let (mut processor, offline_rendering_enabled) = if options.offline_rendering {
        let (processor, outcome) = float_au::AuProcessor::instantiate_with_render_mode(
            &descriptor,
            options.sample_rate,
            options.max_block_frames as u32,
            float_au::AuRenderMode::Offline,
        )
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
        let enabled = match outcome {
            float_au::AuRenderModeOutcome::OfflineEnabled => Some(true),
            float_au::AuRenderModeOutcome::OfflineUnsupported { .. } => Some(false),
            float_au::AuRenderModeOutcome::Realtime => Some(false),
        };
        (processor, enabled)
    } else {
        (
            float_au::AuProcessor::instantiate(
                &descriptor,
                options.sample_rate,
                options.max_block_frames as u32,
            )
            .map_err(|error| SandboxError::SharedMemory(error.to_string()))?,
            None,
        )
    };
    #[cfg(target_os = "macos")]
    native_editor::NativeEditor::prepare_appkit();
    processor.set_editor_event_sink(
        transport.as_ref().get_ref() as *const SandboxTransport as *mut std::ffi::c_void,
        Some(native_editor_event_callback),
    );
    // The host retains the listener handle so controller restores performed on
    // the child main thread can suppress their matching AU callback.
    #[cfg(target_os = "macos")]
    let editor_host = processor.editor_host();
    let parameters = processor
        .parameters()
        .iter()
        .map(|parameter| SandboxParameterInfo {
            id: parameter.id,
            name: parameter.name.clone(),
            step_count: 0,
            default_value: parameter.default,
            default_plain: parameter.default,
            unit: parameter.unit.clone(),
            min_plain: parameter.min,
            max_plain: parameter.max,
        })
        .collect();
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut active_view: Option<float_au::AuView> = None;
    #[cfg(target_os = "macos")]
    let (view_width, view_height) = (640, 480);
    let msg = ReadyMessage {
        latency: processor.latency_samples(),
        parameters,
        bus_inputs: au_ready_bus_descriptors(&processor, SandboxBusDirection::Input),
        bus_outputs: au_ready_bus_descriptors(&processor, SandboxBusDirection::Output),
        accepts_midi: descriptor.accepts_midi(),
        is_instrument: descriptor.is_instrument(),
        offline_rendering_enabled,
    };
    writeln!(
        protocol_stdout,
        "ready {}",
        serde_json::to_string(&msg).unwrap()
    )?;
    protocol_stdout.flush()?;
    let (worker_tx, worker_rx) = std::sync::mpsc::sync_channel(8);
    let worker_path = observer.path().to_path_buf();
    let worker = std::thread::spawn(move || {
        let result = run_au_processor_worker(transport, processor, worker_rx);
        if let Err(error) = &result {
            eprintln!("float-plugin-host: processor worker stopped: {error}");
        }
        if result.is_err()
            && let Ok(observer) = SandboxTransport::open_observer(&worker_path)
        {
            observer.health().store(HEALTH_CRASHED, Ordering::Release);
        }
        result
    });
    let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<String>(64);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        while let Ok(Some(line)) = read_bounded_line(&mut reader) {
            if cmd_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut active_editor: Option<native_editor::NativeEditor> = None;
    let mut parent = ParentWatch::new();
    while child_process_health_allows_work(observer.health().load(Ordering::Acquire)) {
        #[cfg(target_os = "macos")]
        native_editor::NativeEditor::maintain_accessory_policy();
        // Audio Units may dispatch asynchronous instrument work from their
        // processing worker onto this child's main queue, even with no editor open.
        #[cfg(target_os = "macos")]
        native_editor::NativeEditor::pump_main_run_loop();
        if parent.parent_is_gone() {
            observer.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        if worker.is_finished() {
            observer.health().store(HEALTH_CRASHED, Ordering::Release);
            break;
        }
        #[cfg(target_os = "macos")]
        if active_editor.is_some() {
            native_editor::NativeEditor::pump_events();
            publish_native_transport_toggles(&observer);
            if active_editor
                .as_ref()
                .is_some_and(|editor| editor.status().is_none())
            {
                active_editor = None;
                let _ = worker_tx.try_send(PluginWorkerCommand::WindowClosed);
            }
        }
        if let Ok(command) = cmd_rx.recv_timeout(Duration::from_millis(10)) {
            let command = command.trim();
            let mut parts = command.splitn(2, ' ');
            let action = parts.next().unwrap_or("");
            let arg = parts.next().unwrap_or("");
            let response = match action {
                "quit" => {
                    let response = worker_request(&worker_tx, PluginWorkerCommand::Quit);
                    observer
                        .health()
                        .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
                    active_editor = None;
                    response
                }
                "reset" => worker_request_pumping(
                    &worker_tx,
                    PluginWorkerCommand::AudioUnitReset,
                    SANDBOX_CONTROL_TIMEOUT,
                ),
                "save" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Save(PathBuf::from(arg), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "load" => worker_request_pumping(
                    &worker_tx,
                    |tx| PluginWorkerCommand::Load(PathBuf::from(arg), tx),
                    SANDBOX_STATE_TIMEOUT,
                ),
                "param" => arg.parse().map_or_else(
                    |_| "error invalid_parameter".to_owned(),
                    |id| worker_request(&worker_tx, |tx| PluginWorkerCommand::Parameter(id, tx)),
                ),
                "editor_restore" => {
                    let mut values = arg.split_whitespace();
                    match (
                        values.next().and_then(|v| v.parse::<u32>().ok()),
                        values.next().and_then(|v| v.parse::<f64>().ok()),
                    ) {
                        (Some(id), Some(value)) if value.is_finite() => {
                            #[cfg(target_os = "macos")]
                            {
                                let controller = active_view
                                    .as_ref()
                                    .map(|view| view.restore_parameter(id, value));
                                match controller {
                                    Some(Ok(())) => worker_request(&worker_tx, |tx| {
                                        PluginWorkerCommand::RestoreProcessor(id, value, tx)
                                    }),
                                    Some(Err(_)) => "error restore_failed".to_owned(),
                                    None => "error no_view".to_owned(),
                                }
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                let _ = (id, value);
                                "error no_view".to_owned()
                            }
                        }
                        _ => "error invalid_parameter".to_owned(),
                    }
                }
                "view_create" => {
                    #[cfg(target_os = "macos")]
                    if active_view.is_none() {
                        active_view = editor_host.create_view();
                    }
                    active_view
                        .as_ref()
                        .and_then(|view| view.size().ok())
                        .map(|(width, height)| format!("ok {width} {height}"))
                        .unwrap_or_else(|| "error not_supported".to_owned())
                }
                "editor_open" => {
                    #[cfg(target_os = "macos")]
                    {
                        if active_view.is_none() {
                            active_view = editor_host.create_view();
                        }
                        if active_editor.is_some() {
                            "error already_open".to_owned()
                        } else if let Some(view) = active_view.as_ref() {
                            let (width, height) = view.size().unwrap_or((view_width, view_height));
                            match native_editor::NativeEditor::open(
                                view.as_native_view(),
                                width,
                                height,
                                arg,
                            ) {
                                Ok(editor) => {
                                    active_editor = Some(editor);
                                    format!("ok {width} {height}")
                                }
                                Err(_) => "error open_failed".to_owned(),
                            }
                        } else {
                            "error no_view".to_owned()
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = arg;
                        "error unavailable".to_owned()
                    }
                }
                "editor_focus" => active_editor
                    .as_ref()
                    .map(native_editor::NativeEditor::focus)
                    .map_or_else(
                        || "error no_editor".to_owned(),
                        |r| r.map_or_else(|_| "error focus_failed".to_owned(), |_| "ok".to_owned()),
                    ),
                "editor_resize" => {
                    let mut values = arg.split_whitespace();
                    let width = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let height = values.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    active_editor
                        .as_ref()
                        .map(|editor| editor.resize(width, height))
                        .map_or_else(
                            || "error no_editor".to_owned(),
                            |r| {
                                r.map_or_else(
                                    |_| "error resize_failed".to_owned(),
                                    |_| "ok".to_owned(),
                                )
                            },
                        )
                }
                "editor_snapshot" | "editor_input" => {
                    native_computer::command(action, arg, active_editor.as_ref())
                }
                "editor_status" => active_editor
                    .as_ref()
                    .and_then(native_editor::NativeEditor::status)
                    .map_or_else(|| "closed".to_owned(), |(w, h)| format!("open {w} {h}")),
                "editor_policy" => native_editor::NativeEditor::activation_policy().map_or_else(
                    || "error unavailable".to_owned(),
                    |policy| format!("ok {policy}"),
                ),
                "editor_close" => {
                    active_editor = None;
                    let boundary =
                        worker_request(&worker_tx, PluginWorkerCommand::WindowClosedSync);
                    if sandbox_diagnostics_enabled() {
                        eprintln!(
                            "float-plugin-host: editor_close category={}",
                            editor_close_diagnostic_category(&boundary)
                        );
                    }
                    if boundary == "ok" {
                        "ok".to_owned()
                    } else {
                        "error editor_close_boundary".to_owned()
                    }
                }
                _ => "error unsupported_command".to_owned(),
            };
            writeln!(protocol_stdout, "{response}")?;
            protocol_stdout.flush()?;
            if action == "quit" {
                break;
            }
        }
    }
    #[cfg(target_os = "macos")]
    drop(active_editor.take());
    if observer.health().load(Ordering::Acquire) == HEALTH_AVAILABLE {
        observer
            .health()
            .store(HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    }
    drop(worker_tx);
    let _ = worker.join();
    Ok(())
}

struct FixedDelay {
    latency: usize,
    cursor: usize,
    left: [f32; MAX_SANDBOX_LATENCY_SAMPLES],
    right: [f32; MAX_SANDBOX_LATENCY_SAMPLES],
}

impl FixedDelay {
    fn new(latency: u32) -> Self {
        Self {
            latency: latency as usize,
            cursor: 0,
            left: [0.0; MAX_SANDBOX_LATENCY_SAMPLES],
            right: [0.0; MAX_SANDBOX_LATENCY_SAMPLES],
        }
    }

    fn process(&mut self, channel: usize, input: f32) -> f32 {
        if self.latency == 0 {
            return input;
        }
        let index = self.cursor % self.latency;
        if channel == 0 {
            std::mem::replace(&mut self.left[index], input)
        } else {
            let output = std::mem::replace(&mut self.right[index], input);
            self.cursor = self.cursor.wrapping_add(1);
            output
        }
    }
}

struct SandboxTransport {
    _file: File,
    mmap: MmapMut,
    path: PathBuf,
    remove_on_drop: bool,
}

impl SandboxTransport {
    fn create(latency_samples: u32) -> Result<Self, SandboxError> {
        let path = unique_transport_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.set_len(MAP_LEN as u64)?;
        let mmap = map_file_mut(&file)?;
        let transport = Self {
            _file: file,
            mmap,
            path,
            remove_on_drop: true,
        };
        transport.initialize(latency_samples);
        Ok(transport)
    }

    fn anonymous(latency_samples: u32) -> Result<Self, SandboxError> {
        let path = unique_transport_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        file.set_len(MAP_LEN as u64)?;
        let mmap = map_file_mut(&file)?;
        let transport = Self {
            _file: file,
            mmap,
            path,
            remove_on_drop: true,
        };
        transport.initialize(latency_samples);
        Ok(transport)
    }

    fn open(path: impl AsRef<Path>) -> Result<Self, SandboxError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.as_ref())?;
        // A host built from an older layout creates a shorter file. Mapping
        // past its end would fault on the first access to the newer fields.
        if file.metadata()?.len() < MAP_LEN as u64 {
            return Err(SandboxError::SharedMemory(
                "shared-memory layout is older than this plug-in host".to_owned(),
            ));
        }
        let mmap = map_file_mut(&file)?;
        Ok(Self {
            _file: file,
            mmap,
            path: path.as_ref().to_path_buf(),
            remove_on_drop: true,
        })
    }

    fn open_observer(path: impl AsRef<Path>) -> Result<Self, SandboxError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path.as_ref())?;
        if file.metadata()?.len() < MAP_LEN as u64 {
            return Err(SandboxError::SharedMemory(
                "shared-memory layout is older than this plug-in host".to_owned(),
            ));
        }
        let mmap = map_file_mut(&file)?;
        Ok(Self {
            _file: file,
            mmap,
            path: path.as_ref().to_path_buf(),
            remove_on_drop: false,
        })
    }

    fn initialize(&self, latency_samples: u32) {
        self.input_sequence().store(0, Ordering::Release);
        self.output_sequence().store(0, Ordering::Release);
        self.input_frames()
            .store(DEFAULT_SANDBOX_BLOCK_FRAMES as u32, Ordering::Release);
        self.gain_bits().store(1.0_f64.to_bits(), Ordering::Release);
        self.health()
            .store(PluginHealth::Available.code(), Ordering::Release);
        self.heartbeat_sequence().store(1, Ordering::Release);
        let is_clamped = latency_samples > MAX_SANDBOX_LATENCY_SAMPLES as u32;
        self.child_delay_samples().store(
            latency_samples.min(MAX_SANDBOX_LATENCY_SAMPLES as u32),
            Ordering::Release,
        );
        self.latency_clamped()
            .store(if is_clamped { 1 } else { 0 }, Ordering::Release);
        self.raw_latency_samples()
            .store(latency_samples, Ordering::Release);
        self.restart_component_flags().store(0, Ordering::Release);
        self.editor_event_sequence().store(0, Ordering::Release);
        for offset in [
            EDITOR_PROTECTED_SEQUENCE,
            EDITOR_VENDOR_SEQUENCE,
            EDITOR_ACTIVE_GESTURES,
            EDITOR_TRANSPORT_TOGGLES,
        ] {
            self.atomic_u64(offset).store(0, Ordering::Release);
        }
        for sequence in 0..MAX_EDITOR_EVENTS as u64 {
            self.editor_event_slot_sequence(sequence)
                .store(0, Ordering::Release);
        }
        for block in 0..SANDBOX_RING_BLOCKS {
            self.param_event_count(block).store(0, Ordering::Release);
            self.note_event_count(block).store(0, Ordering::Release);
            self.input_frame_count(block).store(0, Ordering::Release);
            self.write_transport_info(block, &SandboxTransportInfo::default());
            self.output_block_sequence(block)
                .store(0, Ordering::Release);
            self.input_generation(block).store(0, Ordering::Release);
        }
        for stat in 0..INPUT_EVENT_STAT_COUNT {
            self.input_event_stat(stat).store(0, Ordering::Release);
        }
        for sample in 0..RING_SAMPLES {
            self.input_sample(0, sample)
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
            self.output_sample(0, sample)
                .store(0.0_f32.to_bits(), Ordering::Relaxed);
        }
    }

    fn initialize_bus_descriptors(
        &self,
        inputs: &[SandboxBusDescriptor],
        outputs: &[SandboxBusDescriptor],
    ) {
        let input_count = inputs.len().min(MAX_AUDIO_BUSES);
        let output_count = outputs.len().min(MAX_AUDIO_BUSES);
        self.bus_input_count()
            .store(input_count as u32, Ordering::Release);
        self.bus_output_count()
            .store(output_count as u32, Ordering::Release);
        self.main_bus_index(SandboxBusDirection::Input).store(
            inputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
                .map_or(u32::MAX, |descriptor| descriptor.index),
            Ordering::Release,
        );
        self.main_bus_index(SandboxBusDirection::Output).store(
            outputs
                .iter()
                .find(|descriptor| descriptor.active && descriptor.role == SandboxBusRole::Main)
                .map_or(u32::MAX, |descriptor| descriptor.index),
            Ordering::Release,
        );
        for index in 0..MAX_AUDIO_BUSES {
            if let Some(bus) = inputs.get(index) {
                self.write_bus_descriptor(index, bus);
            } else {
                self.clear_bus_descriptor(index, SandboxBusDirection::Input);
            }
            if let Some(bus) = outputs.get(index) {
                self.write_bus_descriptor(index, bus);
            } else {
                self.clear_bus_descriptor(index, SandboxBusDirection::Output);
            }
        }
    }

    fn write_bus_descriptor(&self, index: usize, descriptor: &SandboxBusDescriptor) {
        let offset = bus_descriptor_offset(descriptor.direction, index);
        self.atomic_u32(offset)
            .store(descriptor.index, Ordering::Release);
        self.atomic_u32(offset + 4)
            .store(descriptor.role as u32, Ordering::Release);
        self.atomic_u32(offset + 8)
            .store(descriptor.channels, Ordering::Release);
        self.atomic_u32(offset + 12)
            .store(u32::from(descriptor.active), Ordering::Release);
    }

    fn clear_bus_descriptor(&self, index: usize, direction: SandboxBusDirection) {
        let offset = bus_descriptor_offset(direction, index);
        self.atomic_u32(offset + 12).store(0, Ordering::Release);
    }

    fn bus_input_count(&self) -> &AtomicU32 {
        self.atomic_u32(BUS_HEADER_BASE)
    }

    fn input_frame_count(&self, block: usize) -> &AtomicU32 {
        self.atomic_u32(BUS_FRAME_COUNTS_BASE + block * std::mem::size_of::<AtomicU32>())
    }

    fn bus_output_count(&self) -> &AtomicU32 {
        self.atomic_u32(BUS_HEADER_BASE + 4)
    }

    fn main_bus_index(&self, direction: SandboxBusDirection) -> &AtomicU32 {
        self.atomic_u32(
            BUS_HEADER_BASE
                + if direction == SandboxBusDirection::Input {
                    8
                } else {
                    12
                },
        )
    }

    fn bus_input_sample(&self, bus: usize, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(
            BUS_INPUT_BASE
                + (bus * BUS_RING_SAMPLES
                    + block * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS
                    + sample)
                    * std::mem::size_of::<u32>(),
        )
    }

    fn bus_output_sample(&self, bus: usize, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(
            BUS_OUTPUT_BASE
                + (bus * BUS_RING_SAMPLES
                    + block * MAX_SANDBOX_BLOCK_FRAMES * MAX_BUS_CHANNELS
                    + sample)
                    * std::mem::size_of::<u32>(),
        )
    }

    fn write_bus_input(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: Option<&[f32]>,
        right: Option<&[f32]>,
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            let sample = frame * MAX_BUS_CHANNELS;
            self.bus_input_sample(bus, block, sample).store(
                left.map_or(0.0, |samples| samples[frame]).to_bits(),
                Ordering::Relaxed,
            );
            self.bus_input_sample(bus, block, sample + 1).store(
                if channels == 2 {
                    right.map_or(0.0, |samples| samples[frame])
                } else {
                    0.0
                }
                .to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    fn write_bus_input_with(
        &self,
        sequence: u64,
        bus: usize,
        frames: usize,
        sample: impl Fn(usize) -> (f32, f32),
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames.min(MAX_SANDBOX_BLOCK_FRAMES) {
            let (left, right) = sample(frame);
            let offset = frame * MAX_BUS_CHANNELS;
            self.bus_input_sample(bus, block, offset)
                .store(left.to_bits(), Ordering::Relaxed);
            self.bus_input_sample(bus, block, offset + 1)
                .store(right.to_bits(), Ordering::Relaxed);
        }
    }

    fn bus_output_frame(&self, sequence: u64, bus: usize, frame: usize) -> (f32, f32) {
        if bus >= MAX_AUDIO_BUSES || frame >= MAX_SANDBOX_BLOCK_FRAMES {
            return (0.0, 0.0);
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let offset = frame * MAX_BUS_CHANNELS;
        (
            f32::from_bits(
                self.bus_output_sample(bus, block, offset)
                    .load(Ordering::Acquire),
            ),
            f32::from_bits(
                self.bus_output_sample(bus, block, offset + 1)
                    .load(Ordering::Acquire),
            ),
        )
    }

    #[cfg(test)]
    fn read_bus_output(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        for frame in 0..frames {
            let (sample_left, sample_right) = self.bus_output_frame(sequence, bus, frame);
            left[frame] = sample_left;
            if channels == 2 {
                right[frame] = sample_right;
            }
        }
    }

    fn clear_bus_input(&self, sequence: u64, bus: usize, frames: usize) {
        self.write_bus_input(sequence, bus, 2, frames, None, None);
    }

    fn read_bus_input(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            let sample = frame * MAX_BUS_CHANNELS;
            left[frame] = f32::from_bits(
                self.bus_input_sample(bus, block, sample)
                    .load(Ordering::Acquire),
            );
            if channels == 2 {
                right[frame] = f32::from_bits(
                    self.bus_input_sample(bus, block, sample + 1)
                        .load(Ordering::Acquire),
                );
            }
        }
    }

    fn write_bus_output(
        &self,
        sequence: u64,
        bus: usize,
        channels: u32,
        frames: usize,
        left: &[f32],
        right: &[f32],
    ) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            let sample = frame * MAX_BUS_CHANNELS;
            self.bus_output_sample(bus, block, sample)
                .store(left[frame].to_bits(), Ordering::Relaxed);
            self.bus_output_sample(bus, block, sample + 1).store(
                if channels == 2 { right[frame] } else { 0.0 }.to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write_input(
        &self,
        sequence: u64,
        frames: usize,
        input: &[AtomicU32; BLOCK_SAMPLES],
        mirror_main_bus: bool,
    ) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for (sample, value) in input.iter().take(frames * CHANNELS).enumerate() {
            self.input_sample(block, sample)
                .store(value.load(Ordering::Relaxed), Ordering::Relaxed);
        }
        if mirror_main_bus {
            let main_bus = self
                .main_bus_index(SandboxBusDirection::Input)
                .load(Ordering::Acquire);
            if main_bus < MAX_AUDIO_BUSES as u32 {
                for frame in 0..frames {
                    let sample = frame * CHANNELS;
                    self.bus_input_sample(main_bus as usize, block, sample)
                        .store(input[sample].load(Ordering::Relaxed), Ordering::Relaxed);
                    self.bus_input_sample(main_bus as usize, block, sample + 1)
                        .store(input[sample + 1].load(Ordering::Relaxed), Ordering::Relaxed);
                }
            }
        }
        self.input_frames().store(frames as u32, Ordering::Release);
        self.input_frame_count(block)
            .store(frames as u32, Ordering::Release);
        // The slot's events were queued before this call; tag them with their
        // generation before the sequence makes the block visible.
        self.input_generation(block)
            .store(sequence, Ordering::SeqCst);
        self.input_sequence().store(sequence, Ordering::Release);
    }

    /// Invalidates the input event slot that `sequence` will reuse and empties it.
    ///
    /// The generation is cleared before the counts so a child still copying the
    /// previous generation of this slot fails its post-copy validation.
    fn reset_input_slot(&self, sequence: u64) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        self.input_generation(block).store(0, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.param_event_count(block).store(0, Ordering::SeqCst);
        self.note_event_count(block).store(0, Ordering::SeqCst);
    }

    /// Copies the events of exactly input generation `sequence` into fixed buffers.
    ///
    /// Returns `None` when the slot no longer (or not yet) holds that generation,
    /// including when the host started reusing it during the copy. Lock-free,
    /// allocation-free and bounded by `MAX_BLOCK_PARAM_EVENTS` per kind.
    fn read_input_events(
        &self,
        sequence: u64,
        notes: &mut [SandboxMidiEvent; MAX_BLOCK_PARAM_EVENTS],
        params: &mut [InputParamEvent; MAX_BLOCK_PARAM_EVENTS],
    ) -> Option<(usize, usize)> {
        if sequence == 0 {
            return None;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        if self.input_generation(block).load(Ordering::SeqCst) != sequence {
            return None;
        }
        let param_count = (self.param_event_count(block).load(Ordering::Acquire) as usize)
            .min(MAX_BLOCK_PARAM_EVENTS);
        for (index, param) in params.iter_mut().enumerate().take(param_count) {
            *param = InputParamEvent {
                parameter_id: self.param_event_id(block, index).load(Ordering::Acquire),
                sample_offset: self
                    .param_event_offset(block, index)
                    .load(Ordering::Acquire),
                value: f64::from_bits(self.param_event_value(block, index).load(Ordering::Acquire)),
            };
        }
        let note_count = (self.note_event_count(block).load(Ordering::Acquire) as usize)
            .min(MAX_BLOCK_PARAM_EVENTS);
        for (index, note) in notes.iter_mut().enumerate().take(note_count) {
            let flags = self.note_event_flags(block, index).load(Ordering::Acquire);
            *note = SandboxMidiEvent {
                sample_offset: self.note_event_offset(block, index).load(Ordering::Acquire),
                data: [
                    ((flags >> 8) & 0xff) as u8,
                    self.note_event_key(block, index).load(Ordering::Acquire) as u8,
                    (flags & 0xff) as u8,
                ],
            };
        }
        fence(Ordering::SeqCst);
        (self.input_generation(block).load(Ordering::SeqCst) == sequence)
            .then_some((note_count, param_count))
    }

    fn input_generation(&self, block: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u64(INPUT_GENERATION_BASE + block * std::mem::size_of::<AtomicU64>())
    }

    fn input_event_stat(&self, stat: usize) -> &AtomicU64 {
        assert!(stat < INPUT_EVENT_STAT_COUNT);
        self.atomic_u64(INPUT_EVENT_STATS_BASE + stat * std::mem::size_of::<AtomicU64>())
    }

    fn record_input_event_stats(&self, stats: InputCollectStats) {
        for (stat, value) in [
            (INPUT_STAT_RECOVERED_BLOCKS, stats.recovered_blocks),
            (INPUT_STAT_LOST_BLOCKS, stats.lost_blocks),
            (INPUT_STAT_DROPPED_EVENTS, stats.dropped_events),
        ] {
            if value != 0 {
                self.input_event_stat(stat)
                    .fetch_add(value, Ordering::Relaxed);
            }
        }
    }

    /// Publishes a completed output payload after every output bus is stored.
    fn publish_output_block(&self, sequence: u64) {
        self.output_block_sequence(sequence as usize % SANDBOX_RING_BLOCKS)
            .store(sequence, Ordering::SeqCst);
        self.output_sequence().store(sequence, Ordering::Release);
    }

    /// Invalidates a reused ring slot before the child starts rewriting its payload.
    fn begin_output_block(&self, sequence: u64) {
        self.output_block_sequence(sequence as usize % SANDBOX_RING_BLOCKS)
            .swap(0, Ordering::SeqCst);
    }

    /// Whether this exact generation, rather than a stale ring-slot reuse, exists.
    fn has_output_block(&self, sequence: u64) -> bool {
        self.output_block_sequence(sequence as usize % SANDBOX_RING_BLOCKS)
            .load(Ordering::SeqCst)
            == sequence
    }

    fn write_legacy_output_from_bus(
        &self,
        sequence: u64,
        frames: usize,
        left: &[f32],
        right: &[f32],
    ) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for (frame, left_sample) in left.iter().enumerate().take(frames) {
            self.output_sample(block, frame * CHANNELS)
                .store(left_sample.to_bits(), Ordering::Relaxed);
            self.output_sample(block, frame * CHANNELS + 1).store(
                right.get(frame).copied().unwrap_or(0.0).to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    fn mirror_legacy_output_to_bus(&self, sequence: u64, frames: usize, bus: usize) {
        if bus >= MAX_AUDIO_BUSES {
            return;
        }
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for frame in 0..frames {
            let sample = frame * CHANNELS;
            self.bus_output_sample(bus, block, sample).store(
                self.output_sample(block, sample).load(Ordering::Acquire),
                Ordering::Relaxed,
            );
            self.bus_output_sample(bus, block, sample + 1).store(
                self.output_sample(block, sample + 1)
                    .load(Ordering::Acquire),
                Ordering::Relaxed,
            );
        }
    }

    fn read_output(&self, sequence: u64, frames: usize, output: &[AtomicU32; BLOCK_SAMPLES]) {
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        for (sample, target) in output.iter().take(frames * CHANNELS).enumerate() {
            target.store(
                self.output_sample(block, sample).load(Ordering::Acquire),
                Ordering::Release,
            );
        }
    }

    fn input_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(INPUT_SEQUENCE)
    }

    fn output_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(OUTPUT_SEQUENCE)
    }

    fn output_block_sequence(&self, block: usize) -> &AtomicU64 {
        debug_assert!(block < SANDBOX_RING_BLOCKS);
        let offset =
            TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE + OUTPUT_BLOCK_SEQUENCE_OFFSET;
        self.atomic_u64(offset)
    }

    fn input_frames(&self) -> &AtomicU32 {
        self.atomic_u32(INPUT_FRAMES)
    }

    fn gain_bits(&self) -> &AtomicU64 {
        self.atomic_u64(GAIN_BITS)
    }

    fn health(&self) -> &AtomicU32 {
        self.atomic_u32(HEALTH)
    }

    fn heartbeat_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(HEARTBEAT_SEQUENCE)
    }

    fn child_delay_samples(&self) -> &AtomicU32 {
        self.atomic_u32(CHILD_DELAY_SAMPLES)
    }

    fn restart_component_flags(&self) -> &AtomicU32 {
        self.atomic_u32(RESTART_COMPONENT_FLAGS)
    }

    fn latency_clamped(&self) -> &AtomicU32 {
        self.atomic_u32(LATENCY_CLAMPED)
    }

    fn raw_latency_samples(&self) -> &AtomicU32 {
        self.atomic_u32(RAW_LATENCY_SAMPLES)
    }

    fn editor_event_sequence(&self) -> &AtomicU64 {
        self.atomic_u64(EDITOR_EVENT_SEQUENCE)
    }

    fn editor_event_field(&self, sequence: u64, field: usize) -> usize {
        let slot = sequence as usize % MAX_EDITOR_EVENTS;
        EDITOR_EVENTS_DATA_BASE + slot * EDITOR_EVENT_SIZE + field
    }

    fn editor_event_kind(&self, sequence: u64) -> &AtomicU32 {
        self.atomic_u32(self.editor_event_field(sequence, 8))
    }

    fn editor_event_slot_sequence(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 0))
    }

    fn editor_event_parameter_id(&self, sequence: u64) -> &AtomicU32 {
        self.atomic_u32(self.editor_event_field(sequence, 12))
    }

    fn editor_event_value(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 16))
    }

    fn editor_event_gesture_id(&self, sequence: u64) -> &AtomicU64 {
        self.atomic_u64(self.editor_event_field(sequence, 24))
    }

    /// Takes at most `max` pending presses; the remainder stays in the shared counter.
    fn take_editor_transport_toggles(&self, max: u32) -> u32 {
        let counter = self.atomic_u64(EDITOR_TRANSPORT_TOGGLES);
        let limit = u64::from(max);
        let previous = counter
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
                Some(pending - pending.min(limit))
            })
            .unwrap_or(0);
        // `previous.min(limit)` never exceeds `max`, so it always fits in u32.
        u32::try_from(previous.min(limit)).unwrap_or(max)
    }

    fn push_editor_event(&self, event: SandboxEditorEvent) {
        self.publish_editor_event(
            event.kind as u32,
            event.parameter_id,
            event.value,
            event.gesture_id,
        );
    }

    fn push_unrecognized_editor_event(&self, raw_kind: u32) {
        self.publish_editor_event(raw_kind, 0, 0.0, 0);
    }

    fn editor_event_is_external(&self, kind: u32) -> bool {
        kind == SandboxEditorEventKind::ExternalState as u32
    }

    fn publish_editor_event(&self, kind: u32, parameter_id: u32, value: f64, gesture_id: u64) {
        let sequence = self
            .editor_event_sequence()
            .load(Ordering::Relaxed)
            .wrapping_add(1);
        if self.editor_event_is_external(kind) {
            self.atomic_u64(EDITOR_VENDOR_SEQUENCE)
                .store(sequence, Ordering::Release);
        } else {
            self.atomic_u64(EDITOR_PROTECTED_SEQUENCE)
                .store(sequence, Ordering::Release);
            match SandboxEditorEventKind::from_raw(kind) {
                Some(
                    SandboxEditorEventKind::BeginEdit | SandboxEditorEventKind::SyntheticBeginEdit,
                ) => {
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .fetch_add(1, Ordering::AcqRel);
                }
                Some(
                    SandboxEditorEventKind::EndEdit | SandboxEditorEventKind::SyntheticEndEdit,
                ) => {
                    let active = self
                        .atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .load(Ordering::Acquire);
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .store(active.saturating_sub(1), Ordering::Release);
                }
                Some(SandboxEditorEventKind::WindowClosed) => {
                    self.atomic_u64(EDITOR_ACTIVE_GESTURES)
                        .store(0, Ordering::Release);
                }
                _ => {}
            }
        }
        self.editor_event_parameter_id(sequence)
            .store(parameter_id, Ordering::Relaxed);
        self.editor_event_value(sequence)
            .store(value.to_bits(), Ordering::Relaxed);
        self.editor_event_gesture_id(sequence)
            .store(gesture_id, Ordering::Relaxed);
        self.editor_event_kind(sequence)
            .store(kind, Ordering::Relaxed);
        self.editor_event_slot_sequence(sequence)
            .store(sequence, Ordering::Release);
        self.editor_event_sequence()
            .store(sequence, Ordering::Release);
    }

    fn read_editor_event(&self, sequence: u64) -> Option<SandboxEditorEvent> {
        if self.editor_event_sequence().load(Ordering::Acquire) < sequence
            || self
                .editor_event_slot_sequence(sequence)
                .load(Ordering::Acquire)
                != sequence
        {
            return None;
        }
        let kind = SandboxEditorEventKind::from_raw(
            self.editor_event_kind(sequence).load(Ordering::Acquire),
        )?;
        Some(SandboxEditorEvent {
            kind,
            parameter_id: self
                .editor_event_parameter_id(sequence)
                .load(Ordering::Acquire),
            value: f64::from_bits(self.editor_event_value(sequence).load(Ordering::Acquire)),
            gesture_id: self
                .editor_event_gesture_id(sequence)
                .load(Ordering::Acquire),
        })
    }

    fn param_event_count(&self, block: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u32(PARAM_EVENTS_COUNT_BASE + block * std::mem::size_of::<u32>())
    }

    fn param_event_id(&self, block: usize, index: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE;
        self.atomic_u32(offset)
    }

    fn param_event_offset(&self, block: usize, index: usize) -> &std::sync::atomic::AtomicI32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE
            + 4;
        self.atomic_i32(offset)
    }

    fn param_event_value(&self, block: usize, index: usize) -> &AtomicU64 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        let offset = PARAM_EVENTS_DATA_BASE
            + block * MAX_BLOCK_PARAM_EVENTS * PARAM_EVENT_SIZE
            + index * PARAM_EVENT_SIZE
            + 8;
        self.atomic_u64(offset)
    }

    fn note_event_count(&self, block: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        self.atomic_u32(NOTE_EVENTS_COUNT_BASE + block * std::mem::size_of::<u32>())
    }

    fn note_event_offset(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 0)
    }

    fn note_event_key(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 4)
    }

    fn note_event_flags(&self, block: usize, index: usize) -> &AtomicU32 {
        self.note_event_field(block, index, 8)
    }

    fn note_event_field(&self, block: usize, index: usize, field: usize) -> &AtomicU32 {
        assert!(block < SANDBOX_RING_BLOCKS);
        assert!(index < MAX_BLOCK_PARAM_EVENTS);
        self.atomic_u32(
            NOTE_EVENTS_DATA_BASE
                + block * MAX_BLOCK_PARAM_EVENTS * NOTE_EVENT_SIZE
                + index * NOTE_EVENT_SIZE
                + field,
        )
    }

    fn input_sample(&self, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(INPUT_BASE + (block * BLOCK_SAMPLES + sample) * std::mem::size_of::<u32>())
    }

    fn output_sample(&self, block: usize, sample: usize) -> &AtomicU32 {
        self.atomic_u32(OUTPUT_BASE + (block * BLOCK_SAMPLES + sample) * std::mem::size_of::<u32>())
    }

    fn atomic_u64(&self, offset: usize) -> &AtomicU64 {
        assert_eq!(offset % std::mem::align_of::<AtomicU64>(), 0);
        assert!(offset + HEADER_U64 <= self.mmap.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe { &*(self.mmap.as_ptr().add(offset).cast::<AtomicU64>()) }
    }

    fn atomic_u32(&self, offset: usize) -> &AtomicU32 {
        assert_eq!(offset % std::mem::align_of::<AtomicU32>(), 0);
        assert!(offset + std::mem::size_of::<AtomicU32>() <= self.mmap.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe { &*(self.mmap.as_ptr().add(offset).cast::<AtomicU32>()) }
    }

    fn atomic_i32(&self, offset: usize) -> &std::sync::atomic::AtomicI32 {
        assert_eq!(
            offset % std::mem::align_of::<std::sync::atomic::AtomicI32>(),
            0
        );
        assert!(offset + std::mem::size_of::<std::sync::atomic::AtomicI32>() <= self.mmap.len());
        // SAFETY: offsets are fixed, aligned, within the live mmap, and used only as
        // atomics for cross-process synchronization.
        unsafe {
            &*(self
                .mmap
                .as_ptr()
                .add(offset)
                .cast::<std::sync::atomic::AtomicI32>())
        }
    }

    /// Stores the transport info for the given ring block.
    ///
    /// Each ring slot must have a single writer. Callers must serialize writes
    /// to the same slot; readers may run concurrently in another process.
    pub fn write_transport_info(&self, block: usize, info: &SandboxTransportInfo) {
        assert!(block < SANDBOX_RING_BLOCKS);
        let offset = TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE;
        assert!(offset + TRANSPORT_INFO_SIZE <= self.mmap.len());
        // The last reserved word is a per-slot seqlock. `write_transport_info` has
        // one producer per ring slot; atomics make reuse race-free across processes.
        let sequence = self.atomic_u32(offset + 52);
        let even = sequence.load(Ordering::SeqCst) & !1;
        sequence.store(even.wrapping_add(1), Ordering::SeqCst);
        self.atomic_u64(offset)
            .store(info.sample_rate.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 8)
            .store(info.tempo.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 16)
            .store(info.project_time_samples as u64, Ordering::SeqCst);
        self.atomic_u64(offset + 24)
            .store(info.project_time_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 32)
            .store(info.bar_position_music.to_bits(), Ordering::SeqCst);
        self.atomic_i32(offset + 40)
            .store(info.time_sig_numerator, Ordering::SeqCst);
        self.atomic_i32(offset + 44)
            .store(info.time_sig_denominator, Ordering::SeqCst);
        self.atomic_u32(offset + 48)
            .store(info.flags, Ordering::SeqCst);
        self.atomic_u64(offset + 64)
            .store(info.cycle_start_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 72)
            .store(info.cycle_end_music.to_bits(), Ordering::SeqCst);
        self.atomic_u64(offset + 80)
            .store(info.timeline_epoch, Ordering::SeqCst);
        sequence.store(even.wrapping_add(2), Ordering::SeqCst);
    }

    /// Reads the transport info for the given ring block.
    #[cfg(test)]
    pub fn read_transport_info(&self, block: usize) -> SandboxTransportInfo {
        self.try_read_transport_info(block).unwrap_or_default()
    }

    /// Reads a coherent transport snapshot with bounded retries.
    ///
    /// Native workers must skip an unavailable snapshot instead of sending a
    /// made-up default tempo or relocation epoch to a plug-in.
    pub fn try_read_transport_info(&self, block: usize) -> Option<SandboxTransportInfo> {
        assert!(block < SANDBOX_RING_BLOCKS);
        let offset = TRANSPORT_DATA_BASE + block * TRANSPORT_INFO_SIZE;
        assert!(offset + TRANSPORT_INFO_SIZE <= self.mmap.len());
        let sequence = self.atomic_u32(offset + 52);
        for _ in 0..4 {
            let before = sequence.load(Ordering::SeqCst);
            if before & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let info = SandboxTransportInfo {
                sample_rate: f64::from_bits(self.atomic_u64(offset).load(Ordering::SeqCst)),
                tempo: f64::from_bits(self.atomic_u64(offset + 8).load(Ordering::SeqCst)),
                project_time_samples: self.atomic_u64(offset + 16).load(Ordering::SeqCst) as i64,
                project_time_music: f64::from_bits(
                    self.atomic_u64(offset + 24).load(Ordering::SeqCst),
                ),
                bar_position_music: f64::from_bits(
                    self.atomic_u64(offset + 32).load(Ordering::SeqCst),
                ),
                time_sig_numerator: self.atomic_i32(offset + 40).load(Ordering::SeqCst),
                time_sig_denominator: self.atomic_i32(offset + 44).load(Ordering::SeqCst),
                flags: self.atomic_u32(offset + 48).load(Ordering::SeqCst),
                _reserved: [0; 3],
                cycle_start_music: f64::from_bits(
                    self.atomic_u64(offset + 64).load(Ordering::SeqCst),
                ),
                cycle_end_music: f64::from_bits(
                    self.atomic_u64(offset + 72).load(Ordering::SeqCst),
                ),
                timeline_epoch: self.atomic_u64(offset + 80).load(Ordering::SeqCst),
            };
            let after = sequence.load(Ordering::SeqCst);
            if before == after {
                return Some(info);
            }
        }
        // A producer overlap is unavailable, never a fictitious transport update.
        None
    }
}

struct SandboxHealthMonitor {
    last_heartbeat_sequence: u64,
    last_heartbeat_at: Instant,
    hang_deadline: Duration,
}

impl SandboxHealthMonitor {
    fn new() -> Self {
        Self {
            last_heartbeat_sequence: 1,
            last_heartbeat_at: Instant::now(),
            hang_deadline: SANDBOX_HANG_DEADLINE,
        }
    }

    /// Returns how long the child heartbeat has been unchanged.
    fn observe_heartbeat(&mut self, sequence: u64) -> Duration {
        if sequence != self.last_heartbeat_sequence {
            self.last_heartbeat_sequence = sequence;
            self.last_heartbeat_at = Instant::now();
            return Duration::ZERO;
        }
        self.last_heartbeat_at.elapsed()
    }
}

impl Drop for SandboxTransport {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn map_file_mut(file: &File) -> Result<MmapMut, SandboxError> {
    // SAFETY: the file is resized to MAP_LEN before mapping and held open for
    // the mapping lifetime. All access is mediated by fixed atomic offsets.
    let mmap = unsafe { MmapOptions::new().len(MAP_LEN).map_mut(file) }
        .map_err(|error| SandboxError::SharedMemory(error.to_string()))?;
    lock_mapping(&mmap)?;
    Ok(mmap)
}

#[cfg(unix)]
fn lock_mapping(mmap: &MmapMut) -> Result<(), SandboxError> {
    // SAFETY: the pointer and length come from a live mapping owned by `mmap`.
    // This is called only during non-RT setup to remove major-fault/writeback
    // risk from the later audio callback path.
    let result = unsafe { libc::mlock(mmap.as_ptr().cast(), mmap.len()) };
    if result == 0 {
        Ok(())
    } else {
        Err(SandboxError::SharedMemory(
            std::io::Error::last_os_error().to_string(),
        ))
    }
}

#[cfg(windows)]
const WINDOWS_WORKING_SET_GROW_ATTEMPTS: usize = 8;

#[cfg(windows)]
fn lock_mapping(mmap: &MmapMut) -> Result<(), SandboxError> {
    use windows_sys::Win32::System::Memory::VirtualLock;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessWorkingSetSize, SetProcessWorkingSetSize,
    };

    // Most mappings fit inside the default quota. Only grow the process
    // working set after VirtualLock reports that the quota is exhausted.
    if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
        return Ok(());
    }

    // Serialize quota growth and retry first: another setup thread may have
    // expanded the quota while this thread waited for the lock.
    let _guard = WINDOWS_WORKING_SET_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
        return Ok(());
    }
    let process = unsafe { GetCurrentProcess() };
    // Unserialized fast-path locks on other threads can consume the headroom
    // added here before this thread's retry, so grow and retry a bounded number
    // of times instead of failing on the first lost race.
    for _ in 0..WINDOWS_WORKING_SET_GROW_ATTEMPTS {
        let mut minimum = 0;
        let mut maximum = 0;
        let queried = unsafe { GetProcessWorkingSetSize(process, &mut minimum, &mut maximum) };
        if queried == 0 {
            return Err(SandboxError::SharedMemory(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        let reserve = mmap.len().saturating_add(1024 * 1024);
        let minimum = minimum.saturating_add(reserve);
        let maximum = maximum.max(minimum).saturating_add(reserve);
        let resized = unsafe { SetProcessWorkingSetSize(process, minimum, maximum) };
        if resized == 0 {
            return Err(SandboxError::SharedMemory(
                std::io::Error::last_os_error().to_string(),
            ));
        }

        // SAFETY: all VirtualLock calls use the pointer and length from the live
        // mapping owned by `mmap`. Setup occurs before the RT callback can use it.
        if unsafe { VirtualLock(mmap.as_ptr().cast(), mmap.len()) } != 0 {
            return Ok(());
        }
    }
    Err(SandboxError::SharedMemory(
        std::io::Error::last_os_error().to_string(),
    ))
}

fn unique_transport_path() -> PathBuf {
    let mut path = std::env::temp_dir();
    let id = NEXT_TRANSPORT_ID.fetch_add(1, Ordering::AcqRel);
    path.push(format!(
        "float-sandbox-{}-{}-{}.shm",
        std::process::id(),
        id,
        Instant::now().elapsed().as_nanos()
    ));
    path
}

fn parse_ready_json(line: &str) -> Option<ReadyMessage> {
    let line = line.trim();
    if line.starts_with("ready {") {
        let json_part = &line["ready ".len()..];
        if let Ok(msg) = serde_json::from_str::<ReadyMessage>(json_part) {
            return Some(msg);
        }
    }
    // Fallback parser for plain text
    let mut parts = line.split_whitespace();
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("ready"), Some("latency"), Some(value), None) => {
            let lat = value.parse().ok()?;
            Some(ReadyMessage {
                latency: lat,
                parameters: Vec::new(),
                bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                accepts_midi: false,
                is_instrument: false,
                offline_rendering_enabled: None,
            })
        }
        (Some("ready"), None, None, None) => Some(ReadyMessage {
            latency: 0,
            parameters: Vec::new(),
            bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
            bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
            accepts_midi: false,
            is_instrument: false,
            offline_rendering_enabled: None,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod offline_mode_protocol_tests {
    use super::*;

    #[test]
    fn ready_message_preserves_explicit_offline_mode_fallback() {
        let ready = parse_ready_json(
            r#"ready {"latency":0,"parameters":[],"offline_rendering_enabled":false}"#,
        )
        .unwrap();
        assert_eq!(ready.offline_rendering_enabled, Some(false));
    }

    #[test]
    fn older_ready_message_leaves_offline_mode_unverified() {
        let ready = parse_ready_json(r#"ready {"latency":0,"parameters":[]}"#).unwrap();
        assert_eq!(ready.offline_rendering_enabled, None);
    }
}

fn default_bus_descriptors(
    direction: SandboxBusDirection,
    active: bool,
) -> Vec<SandboxBusDescriptor> {
    if !active {
        return Vec::new();
    }
    vec![SandboxBusDescriptor {
        index: 0,
        direction,
        role: SandboxBusRole::Main,
        channels: 2,
        active: true,
        name: "Main".to_owned(),
    }]
}

#[cfg(feature = "vst3-child")]
fn vst3_ready_bus_descriptors(
    processor: &float_vst3::Vst3Processor,
    direction: SandboxBusDirection,
) -> Vec<SandboxBusDescriptor> {
    let descriptor = processor.audio_bus_descriptor();
    let source = match direction {
        SandboxBusDirection::Input => descriptor.inputs,
        SandboxBusDirection::Output => descriptor.outputs,
    };
    source
        .into_iter()
        .map(|bus| SandboxBusDescriptor {
            index: bus.index,
            direction,
            role: match bus.role {
                float_vst3::Vst3BusRole::Main => SandboxBusRole::Main,
                float_vst3::Vst3BusRole::Sidechain => SandboxBusRole::Sidechain,
                float_vst3::Vst3BusRole::Auxiliary => SandboxBusRole::Auxiliary,
            },
            channels: bus.channels,
            active: bus.active,
            name: bus.name,
        })
        .collect()
}

#[cfg(feature = "au-child")]
fn au_ready_bus_descriptors(
    processor: &float_au::AuProcessor,
    direction: SandboxBusDirection,
) -> Vec<SandboxBusDescriptor> {
    let descriptor = processor.audio_bus_descriptor();
    let source = match direction {
        SandboxBusDirection::Input => descriptor.inputs,
        SandboxBusDirection::Output => descriptor.outputs,
    };
    source
        .into_iter()
        .map(|bus| SandboxBusDescriptor {
            index: bus.index,
            direction,
            role: match bus.role {
                float_au::AuBusRole::Main => SandboxBusRole::Main,
                float_au::AuBusRole::Sidechain => SandboxBusRole::Sidechain,
                float_au::AuBusRole::Auxiliary => SandboxBusRole::Auxiliary,
            },
            channels: bus.channels,
            active: bus.active,
            name: bus.name,
        })
        .collect()
}

fn resolve_bundle_executable(bundle_dir: &Path) -> Option<PathBuf> {
    let exe = bundle_dir
        .join("Contents")
        .join("MacOS")
        .join("float-plugin-host");
    if exe.is_file() { Some(exe) } else { None }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BundleBinaryStamp {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BundleMatchKey {
    bundle: BundleBinaryStamp,
    raw: BundleBinaryStamp,
    plist: Option<BundleBinaryStamp>,
}

type BundleMatchCache = std::sync::OnceLock<Mutex<HashMap<BundleMatchKey, bool>>>;

fn binary_stamp(path: &Path) -> Option<BundleBinaryStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    metadata.is_file().then(|| BundleBinaryStamp {
        path: path.to_path_buf(),
        size: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn source_sha256_from_info_plist(bundle_dir: &Path) -> Option<String> {
    const MAX_INFO_PLIST_BYTES: u64 = 64 * 1024;
    let mut file = File::open(bundle_dir.join("Contents/Info.plist")).ok()?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_INFO_PLIST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_INFO_PLIST_BYTES {
        return None;
    }
    let plist = std::str::from_utf8(&bytes).ok()?;
    let value = plist
        .split_once("<key>FloatSourceBinarySHA256</key>")?
        .1
        .split_once("<string>")?
        .1
        .split_once("</string>")?
        .0
        .trim();
    (value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

fn binary_sha256(path: &Path) -> Option<String> {
    use sha2::Digest;

    let bytes = std::fs::read(path).ok()?;
    Some(format!("{:x}", sha2::Sha256::digest(bytes)))
}

fn bundle_matches_profile_binary(bundle_dir: &Path, bundle_exe: &Path, profile_raw: &Path) -> bool {
    static MATCH_CACHE: BundleMatchCache = std::sync::OnceLock::new();
    let (Some(bundle_stamp), Some(raw_stamp)) =
        (binary_stamp(bundle_exe), binary_stamp(profile_raw))
    else {
        return false;
    };
    let plist_path = bundle_dir.join("Contents/Info.plist");
    let plist_stamp = binary_stamp(&plist_path);
    let key = BundleMatchKey {
        bundle: bundle_stamp,
        raw: raw_stamp,
        plist: plist_stamp,
    };
    let cache = MATCH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut matches = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(result) = matches.get(&key) {
        return *result;
    }
    let equal = if let Some(source_hash) = source_sha256_from_info_plist(bundle_dir) {
        binary_sha256(profile_raw).as_deref() == Some(source_hash.as_str())
    } else {
        // Older, unsigned bundles have no source stamp. Accept only an exact copy.
        std::fs::read(bundle_exe)
            .ok()
            .zip(std::fs::read(profile_raw).ok())
            .is_some_and(|(bundle, raw)| bundle == raw)
    };
    matches.insert(key, equal);
    equal
}

fn cargo_profile_dir(current_exe: &Path) -> Option<&Path> {
    let parent = current_exe.parent()?;
    if parent
        .file_name()
        .is_some_and(|name| name == "debug" || name == "release")
    {
        return Some(parent);
    }
    if parent.file_name().is_some_and(|name| name == "deps") {
        let profile = parent.parent()?;
        if profile
            .file_name()
            .is_some_and(|name| name == "debug" || name == "release")
        {
            return Some(profile);
        }
    }
    None
}

fn discover_host_binary_in(
    env_override: Option<PathBuf>,
    current_exe: Option<PathBuf>,
    cwd: &Path,
    is_macos: bool,
) -> Option<PathBuf> {
    // 1. Explicit override via FLOAT_PLUGIN_HOST_PATH or FLOAT_PLUGIN_HOST
    if let Some(path) = env_override {
        if path.is_file() {
            return Some(path);
        }
        if is_macos && let Some(bundle_exe) = resolve_bundle_executable(&path) {
            return Some(bundle_exe);
        }
    }

    let file_name = format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX);
    if let Some(exe) = current_exe.as_deref() {
        // Installed helpers have their own identity. Only look inside the
        // application's layout, never at another checkout's packaged copy.
        if is_macos
            && let Some(macos_dir) = exe.parent()
            && macos_dir.file_name().is_some_and(|name| name == "MacOS")
            && let Some(contents_dir) = macos_dir.parent()
        {
            for bundle in [
                contents_dir.join("Helpers/FloatPluginHost.app"),
                contents_dir.join("Resources/FloatPluginHost.app"),
                macos_dir.join("FloatPluginHost.app"),
            ] {
                if let Some(binary) = resolve_bundle_executable(&bundle) {
                    return Some(binary);
                }
            }
        }
        if let Some(profile) = cargo_profile_dir(exe) {
            let raw = profile.join(&file_name);
            if is_macos
                && let Some(bundle_exe) =
                    resolve_bundle_executable(&profile.join("FloatPluginHost.app"))
                && bundle_matches_profile_binary(
                    &profile.join("FloatPluginHost.app"),
                    &bundle_exe,
                    &raw,
                )
            {
                return Some(bundle_exe);
            }
            if raw.is_file() {
                return Some(raw);
            }
        } else if let Some(parent) = exe.parent() {
            let raw = parent.join(&file_name);
            if raw.is_file() {
                return Some(raw);
            }
        }
    }
    // Legacy fallback for callers outside a Cargo/application layout.
    [
        cwd.join("target/debug").join(&file_name),
        cwd.join("target/release").join(&file_name),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

fn discover_host_binary() -> Option<PathBuf> {
    let env_override = std::env::var_os("FLOAT_PLUGIN_HOST_PATH")
        .or_else(|| std::env::var_os("FLOAT_PLUGIN_HOST"))
        .map(PathBuf::from);
    let current_exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let is_macos = cfg!(target_os = "macos");

    discover_host_binary_in(env_override, current_exe, &cwd, is_macos)
}

#[cfg(test)]
mod discover_host_binary_tests {
    use super::*;

    #[test]
    fn debug_helper_is_not_replaced_by_a_stale_release_bundle() {
        let temp = TestTempDir::new("matching_profile");
        let debug = temp.path().join("target/debug");
        std::fs::create_dir_all(&debug).unwrap();
        let raw = debug.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"current debug helper").unwrap();
        let stale = temp
            .path()
            .join("target/release/FloatPluginHost.app/Contents/MacOS");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("float-plugin-host"), b"stale release helper").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(debug.join("float-desktop")), temp.path(), true),
            Some(raw)
        );
    }

    struct TestTempDir(PathBuf);
    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create test temp dir");
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_source_hash_plist(bundle_dir: &Path, source: &[u8]) {
        use sha2::Digest;

        let digest = format!("{:x}", sha2::Sha256::digest(source));
        let contents = format!(
            "<plist><dict><key>FloatSourceBinarySHA256</key><string>{digest}</string></dict></plist>"
        );
        std::fs::create_dir_all(bundle_dir.join("Contents")).unwrap();
        std::fs::write(bundle_dir.join("Contents/Info.plist"), contents).unwrap();
    }

    #[test]
    fn development_falls_back_to_raw_when_profile_bundle_is_stale() {
        let temp_dir = TestTempDir::new("test_mac_bundle_prio");
        let root = temp_dir.path();

        // Create raw binary
        let raw_dir = root.join("target").join("release");
        std::fs::create_dir_all(&raw_dir).expect("create raw dir");
        let raw_file = raw_dir.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw_file, b"raw").expect("write raw binary");

        // Create bundle
        let bundle_dir = root
            .join("target")
            .join("release")
            .join("FloatPluginHost.app");
        let bundle_macos = bundle_dir.join("Contents").join("MacOS");
        std::fs::create_dir_all(&bundle_macos).expect("create bundle macos dir");
        let bundle_file = bundle_macos.join("float-plugin-host");
        std::fs::write(&bundle_file, b"bundle").expect("write bundle binary");

        let fake_exe = raw_dir.join("deps").join("float_plugin_sandbox_test");

        // When is_macos = true, bundle must be prioritized
        assert!(bundle_file.is_file());
        let discovered_mac = discover_host_binary_in(None, Some(fake_exe.clone()), root, true);
        assert_eq!(
            discovered_mac,
            Some(raw_file.clone()),
            "a profile bundle that differs from the raw helper must not be selected"
        );

        // When is_macos = false, raw binary must be found (cross-platform compatibility)
        let discovered_other = discover_host_binary_in(None, Some(fake_exe), root, false);
        assert_eq!(
            discovered_other,
            Some(raw_file),
            "non-macOS must discover raw binary"
        );
    }

    #[test]
    fn development_prefers_profile_bundle_when_it_is_an_exact_copy() {
        let temp_dir = TestTempDir::new("test_mac_matching_bundle");
        let profile = temp_dir.path().join("target/release");
        std::fs::create_dir_all(&profile).unwrap();
        let raw = profile.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"current release helper bytes").unwrap();
        let bundle = profile.join("FloatPluginHost.app/Contents/MacOS/float-plugin-host");
        std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        std::fs::copy(&raw, &bundle).unwrap();

        let current_exe = profile.join("deps/float_plugin_sandbox_test");
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe), temp_dir.path(), true),
            Some(bundle),
            "a verified profile bundle gives the child its bundled macOS identity"
        );
    }

    #[test]
    fn development_accepts_signed_profile_bundle_with_matching_source_hash() {
        let temp = TestTempDir::new("test_mac_signed_matching_bundle");
        let profile = temp.path().join("target/release");
        std::fs::create_dir_all(&profile).unwrap();
        let source = b"current release helper before code signing";
        let raw = profile.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, source).unwrap();
        let bundle_dir = profile.join("FloatPluginHost.app");
        let bundle = bundle_dir.join("Contents/MacOS/float-plugin-host");
        std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
        std::fs::write(&bundle, b"code signature changed executable bytes").unwrap();
        write_source_hash_plist(&bundle_dir, source);

        let current_exe = profile.join("deps/float_plugin_sandbox_test");
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe.clone()), temp.path(), true),
            Some(bundle),
            "the signed helper is valid when its embedded plist stamp names this raw build"
        );

        std::fs::write(&raw, b"new helper from a different build with more bytes").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(current_exe), temp.path(), true),
            Some(raw),
            "a stale bundle is rejected when the profile raw helper changes"
        );
    }

    #[test]
    fn macos_discovers_tauri_bundle_resource_location() {
        let temp_dir = TestTempDir::new("test_mac_tauri_res");
        let root = temp_dir.path();

        // Simulate Float DAW.app structure
        let app_contents = root.join("Float DAW.app").join("Contents");
        let app_macos = app_contents.join("MacOS");
        let app_resources = app_contents.join("Resources");
        std::fs::create_dir_all(&app_macos).expect("create app macos dir");
        std::fs::create_dir_all(&app_resources).expect("create app resources dir");

        let current_exe = app_macos.join("Float DAW");
        std::fs::write(&current_exe, b"main app").expect("write main app");

        let helper_bundle = app_resources.join("FloatPluginHost.app");
        let helper_macos = helper_bundle.join("Contents").join("MacOS");
        std::fs::create_dir_all(&helper_macos).expect("create helper macos dir");
        let helper_bin = helper_macos.join("float-plugin-host");
        std::fs::write(&helper_bin, b"helper").expect("write helper binary");

        let discovered = discover_host_binary_in(None, Some(current_exe), root, true);
        assert_eq!(
            discovered,
            Some(helper_bin),
            "must discover FloatPluginHost.app located in app Contents/Resources"
        );
    }

    #[test]
    fn explicit_env_override_takes_precedence() {
        let temp_dir = TestTempDir::new("test_env_override");
        let root = temp_dir.path();

        let override_file = root.join("custom-host");
        std::fs::write(&override_file, b"custom").expect("write custom host");

        // Even with bundle present
        let bundle_dir = root
            .join("target")
            .join("debug")
            .join("FloatPluginHost.app");
        let bundle_macos = bundle_dir.join("Contents").join("MacOS");
        std::fs::create_dir_all(&bundle_macos).expect("create bundle macos dir");
        let bundle_file = bundle_macos.join("float-plugin-host");
        std::fs::write(&bundle_file, b"bundle").expect("write bundle binary");

        let discovered = discover_host_binary_in(
            Some(override_file.clone()),
            Some(root.join("target").join("debug").join("test_exe")),
            root,
            true,
        );
        assert_eq!(
            discovered,
            Some(override_file),
            "explicit env override must take precedence"
        );

        // Env override specifying bundle directory
        let discovered_bundle_dir = discover_host_binary_in(
            Some(bundle_dir),
            Some(root.join("target").join("debug").join("test_exe")),
            root,
            true,
        );
        assert_eq!(
            discovered_bundle_dir,
            Some(bundle_file),
            "explicit env override pointing to .app must resolve Contents/MacOS/float-plugin-host"
        );
    }

    #[test]
    fn fallback_to_raw_binary_when_bundle_missing() {
        let temp_dir = TestTempDir::new("test_fallback_raw");
        let root = temp_dir.path();

        let raw_dir = root.join("target").join("debug");
        std::fs::create_dir_all(&raw_dir).expect("create raw dir");
        let raw_file = raw_dir.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw_file, b"raw").expect("write raw binary");

        let fake_exe = raw_dir.join("deps").join("float_plugin_sandbox_test");

        let discovered = discover_host_binary_in(None, Some(fake_exe), root, true);
        assert_eq!(
            discovered,
            Some(raw_file),
            "must fall back to raw binary when bundle is not present even on macOS"
        );
    }

    #[test]
    fn installed_helper_under_release_directory_is_found() {
        let temp = TestTempDir::new("installed_release_path");
        let bin = temp.path().join("release/Float/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let raw = bin.join(format!("float-plugin-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&raw, b"installed helper").unwrap();
        assert_eq!(
            discover_host_binary_in(None, Some(bin.join("float-desktop")), temp.path(), false),
            Some(raw)
        );
    }
}

#[cfg(test)]
mod editor_open_capture_tests {
    use super::*;

    #[test]
    fn only_successful_editor_responses_allow_state_capture() {
        for open_window in [false, true] {
            for response in ["error no_view", "ok 640 480"] {
                let mut chain = SandboxGainChain::local_fallback(0);
                chain.cross_process = true;
                let (request_tx, request_rx) = std::sync::mpsc::sync_channel(1);
                let (response_tx, response_rx) = std::sync::mpsc::channel();
                *chain.control_tx.lock().unwrap() = Some(request_tx);
                *chain.control_rx.lock().unwrap() = Some(response_rx);
                response_tx.send(response.to_owned()).unwrap();
                let result = if open_window {
                    chain.open_editor("Test")
                } else {
                    chain.view_create()
                };
                assert_eq!(result.is_ok(), response.starts_with("ok "));
                assert_eq!(chain.editor_was_opened(), result.is_ok());
                assert!(request_rx.try_recv().is_ok());
                // Do not ask a simulated child to quit during Drop.
                chain.cross_process = false;
            }
        }
    }
}

#[cfg(test)]
mod offline_block_result_tests {
    use super::*;

    #[test]
    fn checked_offline_result_allows_only_the_expected_priming_prefix() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);
        chain.rebase_offline_render_after_warmup().unwrap();

        let priming = chain
            .process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            )
            .unwrap();
        assert!(matches!(priming, SandboxOfflineBlockOutcome::Priming(_)));

        let ready = chain
            .process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            )
            .unwrap();
        assert!(matches!(ready, SandboxOfflineBlockOutcome::Ready(_)));
    }

    #[test]
    fn checked_offline_result_reports_unhealthy_processor_instead_of_priming() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);
        chain.set_health(PluginHealth::Crashed);

        assert!(matches!(
            chain.process_bus_buffers_offline_block_checked(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            ),
            Err(SandboxOfflineBlockError { .. })
        ));
    }

    #[test]
    fn checked_offline_result_rejects_invalid_bus_shapes() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let wrong_input = SandboxBusBuffer::new(1, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);

        assert!(
            chain
                .process_bus_buffers_offline_block_checked(
                    frames,
                    std::slice::from_ref(&wrong_input),
                    std::slice::from_ref(&output),
                )
                .is_err()
        );
    }
}

#[cfg(test)]
mod editor_event_tests {
    use super::*;

    fn transport_fixture(sequence: u32) -> SandboxTransportInfo {
        SandboxTransportInfo {
            sample_rate: 44_100.0 + f64::from(sequence),
            tempo: 60.0 + f64::from(sequence),
            project_time_samples: i64::from(sequence) * 1_000,
            project_time_music: f64::from(sequence),
            bar_position_music: f64::from(sequence) * 2.0,
            time_sig_numerator: sequence as i32,
            time_sig_denominator: 4,
            flags: TRANSPORT_FLAG_VALID | (sequence << 8),
            _reserved: [0; 3],
            cycle_start_music: f64::from(sequence) * 4.0,
            cycle_end_music: f64::from(sequence) * 8.0,
            timeline_epoch: u64::from(sequence),
        }
    }

    #[test]
    fn transport_info_atomic_slot_roundtrips_all_fields() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let info = transport_fixture(7);
        transport.write_transport_info(2, &info);
        assert_eq!(transport.read_transport_info(2), info);
    }

    #[test]
    fn native_transport_read_rejects_a_writer_overlap_without_defaulting() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let info = transport_fixture(7);
        transport.write_transport_info(0, &info);
        let sequence = transport.atomic_u32(TRANSPORT_DATA_BASE + 52);
        sequence.fetch_add(1, Ordering::SeqCst);
        assert!(transport.try_read_transport_info(0).is_none());
        sequence.fetch_add(1, Ordering::SeqCst);
        assert_eq!(transport.try_read_transport_info(0), Some(info));
    }

    #[test]
    fn output_ring_rejects_a_stale_generation_when_global_sequence_has_advanced() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let old_left = [0.75_f32; 4];
        let old_right = [-0.75_f32; 4];
        transport.write_bus_output(1, 0, 2, 4, &old_left, &old_right);
        transport.publish_output_block(1);

        // Sequence 9 reuses the same ring slot as sequence 1. Simulate a worker
        // that has advanced its global sequence without producing slot 9.
        transport.output_sequence().store(9, Ordering::Release);
        assert!(transport.output_sequence().load(Ordering::Acquire) >= 9);
        assert!(!transport.has_output_block(9));
        assert!(transport.has_output_block(1));

        transport.begin_output_block(9);
        assert!(!transport.has_output_block(1));
        assert!(!transport.has_output_block(9));
        transport.write_bus_output(9, 0, 2, 4, &old_left, &old_right);
        transport.publish_output_block(9);
        assert!(transport.has_output_block(9));

        // Updating transport context does not clobber the audio generation tag.
        transport.write_transport_info(1, &SandboxTransportInfo::default());
        assert!(transport.has_output_block(9));
    }

    #[test]
    fn rt_bus_reader_discards_stale_payload_even_when_global_sequence_is_ahead() {
        let chain = SandboxGainChain::local_fallback(0);
        let frames = chain.block_frames();
        let input = SandboxBusBuffer::new(0, 2, frames);
        let output = SandboxBusBuffer::new(0, 2, frames);

        // Slot 1 still contains an old generation. At local input sequence 9,
        // the next input is 10 and the fixed-latency reader expects output 9.
        let stale_left = vec![0.9_f32; frames];
        let stale_right = vec![-0.9_f32; frames];
        chain
            .transport
            .write_bus_output(1, 0, 2, frames, &stale_left, &stale_right);
        chain.transport.publish_output_block(1);
        chain.input_sequence.store(9, Ordering::Release);
        chain.last_block_frames.store(frames, Ordering::Release);
        chain.last_block_valid.store(true, Ordering::Release);

        let result = chain.process_bus_buffers_rt_block(
            frames,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );

        assert!(!result.ready, "stale slot must be treated as an underrun");
        assert_eq!(chain.underrun_count(), 1);
        assert!(
            output
                .left()
                .iter()
                .all(|sample| f32::from_bits(sample.load(Ordering::Acquire)) == 0.0)
        );
        assert!(
            output
                .right()
                .iter()
                .all(|sample| f32::from_bits(sample.load(Ordering::Acquire)) == 0.0)
        );
    }

    #[test]
    fn output_ring_never_accepts_a_payload_during_concurrent_slot_reuse() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for sequence in 1..=20_000_u64 {
                    transport.begin_output_block(sequence);
                    let value = sequence as f32;
                    let left = [value; 16];
                    let right = [-value; 16];
                    transport.write_bus_output(sequence, 0, 2, 16, &left, &right);
                    transport.publish_output_block(sequence);
                }
            });
            for _ in 0..20_000 {
                let sequence = transport.output_sequence().load(Ordering::Acquire);
                if sequence == 0 || !transport.has_output_block(sequence) {
                    continue;
                }
                let mut samples = [(0.0, 0.0); 16];
                for (frame, sample) in samples.iter_mut().enumerate() {
                    *sample = transport.bus_output_frame(sequence, 0, frame);
                }
                fence(Ordering::SeqCst);
                if transport.has_output_block(sequence) {
                    let expected = sequence as f32;
                    assert!(
                        samples
                            .iter()
                            .all(|&(left, right)| { left == expected && right == -expected })
                    );
                }
            }
        });
    }

    #[test]
    fn transport_info_slot_never_exposes_a_torn_snapshot_during_reuse() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let first = transport_fixture(1);
        let second = transport_fixture(2);
        transport.write_transport_info(0, &first);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for index in 0..50_000 {
                    transport
                        .write_transport_info(0, if index & 1 == 0 { &second } else { &first });
                }
            });
            for _ in 0..50_000 {
                let snapshot = transport.read_transport_info(0);
                assert!(
                    snapshot == first
                        || snapshot == second
                        || snapshot == SandboxTransportInfo::default()
                );
            }
        });
    }

    #[test]
    fn editor_ring_is_bounded_and_reports_overwrite() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        for index in 1..=(MAX_EDITOR_EVENTS as u64 + 3) {
            transport.push_editor_event(SandboxEditorEvent {
                kind: SandboxEditorEventKind::PerformEdit,
                parameter_id: index as u32,
                value: index as f64,
                gesture_id: 7,
            });
        }
        let published = transport.editor_event_sequence().load(Ordering::Acquire);
        assert_eq!(published, (MAX_EDITOR_EVENTS + 3) as u64);
        let first = published - MAX_EDITOR_EVENTS as u64 + 1;
        assert_eq!(transport.read_editor_event(first).unwrap().parameter_id, 4);
        assert!(transport.read_editor_event(1).is_none());
    }

    fn editor_event(kind: SandboxEditorEventKind, gesture_id: u64) -> SandboxEditorEvent {
        SandboxEditorEvent {
            kind,
            parameter_id: 9,
            value: 0.5,
            gesture_id,
        }
    }

    #[test]
    fn external_value_stream_does_not_invalidate_authoritative_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain
            .editor_capture_token()
            .expect("external stream boundary");
        for gesture in 2..302 {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, gesture));
        }
        assert!(
            chain.editor_capture_token_is_current(token),
            "vendor-only notifications during getState must not discard the blob"
        );
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        let token = chain.editor_capture_token().unwrap();
        assert!(chain.acknowledge_authoritative_editor_state(token));
        assert!(
            !chain
                .editor_capture_token()
                .unwrap()
                .requires_authoritative_commit(),
            "a fully captured vendor boundary must not keep clearing later user overrides"
        );
    }

    #[test]
    fn external_stream_acknowledgement_preserves_active_user_gesture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        chain.acknowledge_editor_external_state_change(batch.publication_sequence);
        assert!(
            chain.editor_capture_token().is_none(),
            "a vendor value cannot fabricate End for the user's active Begin"
        );
    }

    #[test]
    fn thousands_of_preset_gestures_recover_without_losing_an_active_user_boundary() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        for gesture in 1..4001 {
            for kind in [
                SandboxEditorEventKind::BeginEdit,
                SandboxEditorEventKind::PerformEdit,
                SandboxEditorEventKind::EndEdit,
            ] {
                chain
                    .transport
                    .push_editor_event(editor_event(kind, gesture));
            }
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.dropped > 10_000);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain.editor_capture_token().unwrap();
        assert!(token.requires_authoritative_commit());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 5000));
        for gesture in 6000..10000 {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, gesture));
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.editor_capture_token_is_current(token));
        assert!(!chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 5000));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn restart_notification_and_vendor_stream_preserve_real_gesture_commit_ack() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        // ExternalState is also restartComponent(kParamValuesChanged).
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        let token = chain.editor_capture_token().unwrap();
        assert!(token.requires_authoritative_commit());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(
            chain.editor_capture_token().is_none(),
            "End waits for CommandBus commit acknowledgement"
        );
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn vendor_notifications_after_close_allow_reopen_without_false_uncertainty() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::ExternalState, 0));
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        chain.attach_editor_consumer();
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn vendor_callbacks_without_an_editor_are_absorbed_for_authoritative_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        assert!(chain.editor_capture_token().is_some());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 1));
        let token = chain
            .editor_capture_token()
            .expect("an unattended callback is opaque vendor state");
        assert!(token.requires_authoritative_commit());
        assert!(chain.editor_capture_token_is_current(token));
        assert!(chain.acknowledge_authoritative_editor_state(token));
        assert!(
            !chain
                .editor_capture_token()
                .unwrap()
                .requires_authoritative_commit()
        );
    }

    #[test]
    fn capture_token_tracks_drained_gesture_begin_and_end() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 17));
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 17));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 17));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 2);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        let token = chain.editor_capture_token().expect("gesture ended");
        assert!(chain.editor_capture_token_is_current(token));

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 18));
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn unattended_begin_is_vendor_state_without_fabricating_a_user_end() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        let token = chain
            .editor_capture_token()
            .expect("no editor consumer owns a user gesture");
        assert!(chain.editor_capture_token_is_current(token));
        assert!(chain.acknowledge_authoritative_editor_state(token));
    }

    #[test]
    fn unsettled_event_query_ignores_latched_uncertainty_alone() {
        let uncertain = SandboxGainChain::local_fallback(0);
        uncertain.mark_editor_capture_uncertain();
        assert!(!uncertain.editor_has_unsettled_events());

        let active = SandboxGainChain::local_fallback(0);
        active
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 18));
        assert!(active.editor_has_unsettled_events());
        active.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(active.editor_has_unsettled_events());
    }

    #[test]
    fn completed_synthetic_triplet_stays_capture_blocked_until_host_ack() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::SyntheticBeginEdit, 31));
        chain.transport.push_editor_event(editor_event(
            SandboxEditorEventKind::SyntheticPerformEdit,
            31,
        ));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::SyntheticEndEdit, 31));

        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 3);
        assert!(batch.events.iter().all(|event| event.kind.is_synthetic()));
        // The host intentionally withholds this ack while its trailing-window
        // value is pending, so a capture token cannot race that commit.
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn event_overflow_recovers_at_an_authoritative_state_boundary() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        for index in 0..=(MAX_EDITOR_EVENTS as u64) {
            chain
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, index));
        }
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.dropped > 0);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_external_state_change(batch.publication_sequence));
        let token = chain
            .editor_capture_token()
            .expect("overflow is now drained");
        assert!(token.requires_authoritative_commit());
        assert!(chain.acknowledge_authoritative_editor_state(token));
    }

    #[test]
    fn explicit_open_editor_gesture_remains_blocked_until_host_acknowledgement() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!batch.capture_uncertain);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::EndEdit, 42));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_events(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn unrecognized_published_event_invalidates_capture_until_editor_close() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.transport.push_unrecognized_editor_event(u32::MAX);
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.dropped, 1);
        assert!(chain.editor_capture_token().is_none());

        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(chain.editor_capture_token().is_none());
        assert!(batch.capture_uncertain);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
    }

    #[test]
    fn editor_close_preserves_events_for_supervisor_before_close_boundary() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain.cross_process = true;
        let (command_tx, command_rx) = std::sync::mpsc::sync_channel(1);
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        chain.control_tx = Mutex::new(Some(command_tx));
        chain.control_rx = Mutex::new(Some(response_rx));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 42));
        let chain = std::sync::Arc::new(chain);
        assert!(chain.editor_capture_token().is_none());

        let child_transport = std::sync::Arc::clone(&chain);
        let child = std::thread::spawn(move || {
            assert_eq!(command_rx.recv().unwrap(), "editor_close\n");
            child_transport
                .transport
                .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
            response_tx.send("ok".to_owned()).unwrap();
        });

        chain.close_editor().unwrap();
        child.join().unwrap();
        assert!(
            chain.editor_capture_token().is_none(),
            "close acknowledgement must not let capture race supervisor event handling"
        );
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert_eq!(batch.events.len(), 2);
        assert_eq!(batch.events[0].kind, SandboxEditorEventKind::BeginEdit);
        assert_eq!(batch.events[0].gesture_id, 42);
        assert_eq!(batch.events[1].kind, SandboxEditorEventKind::WindowClosed);
        assert!(!batch.capture_uncertain);
        assert!(chain.editor_capture_token().is_none());
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn closed_editor_boundary_requires_consumer_ack_after_drain() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.attach_editor_consumer();
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        assert!(!chain.acknowledge_editor_close(1));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!batch.capture_uncertain);
        assert!(chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_some());
    }

    #[test]
    fn callbacks_after_close_boundary_keep_capture_uncertain() {
        let chain = SandboxGainChain::local_fallback(0);
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::WindowClosed, 0));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::BeginEdit, 81));
        chain
            .transport
            .push_editor_event(editor_event(SandboxEditorEventKind::PerformEdit, 81));
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(batch.capture_uncertain);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());
    }

    #[test]
    fn uncertain_editor_requires_processor_replacement_for_capture() {
        let chain = SandboxGainChain::local_fallback(0);
        chain.transport.push_unrecognized_editor_event(u32::MAX);
        chain.drain_editor_events(MAX_EDITOR_EVENTS);
        let close = editor_event(SandboxEditorEventKind::WindowClosed, 0);
        chain.transport.push_editor_event(close);
        let batch = chain.drain_editor_events(MAX_EDITOR_EVENTS);
        assert!(!chain.acknowledge_editor_close(batch.publication_sequence));
        assert!(chain.editor_capture_token().is_none());

        // A newly instantiated processor begins at the project/blob boundary.
        let replacement = SandboxGainChain::local_fallback(0);
        assert!(replacement.editor_capture_token().is_some());
    }

    #[test]
    fn active_restore_blocks_capture_and_completion_invalidates_old_token() {
        let chain = SandboxGainChain::local_fallback(0);
        let token = chain.editor_capture_token().expect("initial boundary");
        let guard = chain.begin_editor_restore();
        let second_guard = chain.begin_editor_restore();
        assert!(chain.editor_capture_token().is_none());
        assert!(!chain.editor_capture_token_is_current(token));
        drop(guard);
        assert!(chain.editor_capture_token().is_none());
        drop(second_guard);
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn direct_restore_keeps_capture_blocked_until_control_response() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.cross_process = true;
        let (command_tx, command_rx) = std::sync::mpsc::sync_channel(1);
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        chain.control_tx = Mutex::new(Some(command_tx));
        chain.control_rx = Mutex::new(Some(response_rx));
        let chain = std::sync::Arc::new(chain);
        let token = chain.editor_capture_token().expect("initial boundary");

        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let child = std::thread::spawn(move || {
            let command = command_rx.recv().unwrap();
            assert!(command.starts_with("editor_restore 9 "));
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            response_tx.send("ok".to_owned()).unwrap();
        });

        let restore_chain = std::sync::Arc::clone(&chain);
        let restore = std::thread::spawn(move || restore_chain.restore_editor_parameter(9, 0.75));
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("restore command entered control worker");
        assert!(chain.editor_capture_token().is_none());
        assert!(!chain.editor_capture_token_is_current(token));

        release_tx.send(()).unwrap();
        assert!(restore.join().unwrap().is_ok());
        child.join().unwrap();
        assert!(chain.editor_capture_token().is_some());
        assert!(!chain.editor_capture_token_is_current(token));
    }

    #[test]
    fn bus_transport_rejects_unsupported_width_without_publishing() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut right = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let accepted = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[SandboxInputBus {
                index: 0,
                channels: 3,
                left: Some(&input),
                right: Some(&input),
            }],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut right,
            }],
        );
        assert!(!accepted);
        assert_eq!(output[0], 0.0);
        assert_eq!(right[0], 0.0);
    }

    #[test]
    fn bus_transport_rejects_width_mismatch_against_ready_descriptor() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut right = [1.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let accepted = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[SandboxInputBus {
                index: 0,
                channels: 1,
                left: Some(&input),
                right: None,
            }],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut right,
            }],
        );
        assert!(!accepted);
        assert_eq!(output[0], 0.0);
        assert_eq!(right[0], 0.0);
    }

    #[test]
    #[ignore = "manual parent-side RT transport microbenchmark"]
    fn benchmark_22_chain_bus_transport_512_frames() {
        const CHAINS: usize = 22;
        const FRAMES: usize = 512;
        const CALLBACKS_PER_TRIAL: usize = 2_000;
        const TRIALS: usize = 5;

        let chains = (0..CHAINS)
            .map(|_| {
                let transport = SandboxTransport::anonymous(0).unwrap();
                let ready = ReadyMessage {
                    latency: 0,
                    parameters: Vec::new(),
                    bus_inputs: default_bus_descriptors(SandboxBusDirection::Input, true),
                    bus_outputs: default_bus_descriptors(SandboxBusDirection::Output, true),
                    accepts_midi: false,
                    is_instrument: false,
                    offline_rendering_enabled: None,
                };
                SandboxGainChain::from_transport(transport, ready, FRAMES, None, None, None, false)
            })
            .collect::<Vec<_>>();
        let inputs = (0..CHAINS)
            .map(|_| SandboxBusBuffer::new(0, 2, FRAMES))
            .collect::<Vec<_>>();
        let outputs = (0..CHAINS)
            .map(|_| SandboxBusBuffer::new(0, 2, FRAMES))
            .collect::<Vec<_>>();
        for input in &inputs {
            for frame in 0..FRAMES {
                input.left()[frame].store((frame as f32).to_bits(), Ordering::Relaxed);
                input.right()[frame].store((-(frame as f32)).to_bits(), Ordering::Relaxed);
            }
        }

        let mut elapsed = Vec::with_capacity(TRIALS);
        for _ in 0..TRIALS {
            let start = Instant::now();
            for _ in 0..CALLBACKS_PER_TRIAL {
                for index in 0..CHAINS {
                    let _ = chains[index].process_bus_buffers_rt_block(
                        FRAMES,
                        std::slice::from_ref(&inputs[index]),
                        std::slice::from_ref(&outputs[index]),
                    );
                }
            }
            elapsed.push(start.elapsed().as_nanos() / CALLBACKS_PER_TRIAL as u128);
        }
        eprintln!("sandbox_bus_transport_ns_per_22_chain_callback={elapsed:?}");
    }

    #[test]
    fn disconnected_sidechain_clears_previous_transport_samples() {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.bus_inputs.push(SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        });
        let main = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let side_left = [0.75_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let side_right = [0.5_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output_right = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let _ = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[
                SandboxInputBus {
                    index: 0,
                    channels: 2,
                    left: Some(&main),
                    right: Some(&main),
                },
                SandboxInputBus {
                    index: 1,
                    channels: 2,
                    left: Some(&side_left),
                    right: Some(&side_right),
                },
            ],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            }],
        );
        let _ = chain.process_buses_rt(
            DEFAULT_SANDBOX_BLOCK_FRAMES,
            &[
                SandboxInputBus {
                    index: 0,
                    channels: 2,
                    left: Some(&main),
                    right: Some(&main),
                },
                SandboxInputBus {
                    index: 1,
                    channels: 2,
                    left: None,
                    right: None,
                },
            ],
            &mut [SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            }],
        );
        let mut cleared_left = [1.0_f32; 1];
        let mut cleared_right = [1.0_f32; 1];
        chain
            .transport
            .read_bus_input(2, 1, 2, 1, &mut cleared_left, &mut cleared_right);
        assert_eq!(cleared_left, [0.0]);
        assert_eq!(cleared_right, [0.0]);
    }

    #[test]
    fn bus_publication_preserves_legacy_audio_across_large_small_large_blocks() {
        const CAPACITY: usize = DEFAULT_SANDBOX_BLOCK_FRAMES;
        let chain = SandboxGainChain::local_fallback(0);
        let input = SandboxBusBuffer::new(0, 2, CAPACITY);
        let output = SandboxBusBuffer::new(0, 2, CAPACITY);
        let mut left = [0.0_f32; CAPACITY];
        let mut right = [0.0_f32; CAPACITY];

        // Sequence 9 reuses sequence 1's large-block slot with a smaller
        // block. Sequence 10 then reuses a prior small-block slot at full size.
        for (call, frames) in [128, 64, 64, 64, 64, 64, 64, 64, 64, 128]
            .into_iter()
            .enumerate()
        {
            let base = 1_000.0 + call as f32 * 1_000.0;
            for frame in 0..frames {
                input.left()[frame].store((base + frame as f32).to_bits(), Ordering::Relaxed);
                input.right()[frame].store((-(base + frame as f32)).to_bits(), Ordering::Relaxed);
            }
            let result = chain.process_bus_buffers_rt_block(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            );
            if call == 0 {
                assert!(!result.ready, "first block is the fixed-latency warmup");
            } else {
                assert!(result.ready);
            }

            let sequence = chain.input_sequence.load(Ordering::Acquire);
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            assert_eq!(
                chain
                    .transport
                    .input_frame_count(block)
                    .load(Ordering::Acquire) as usize,
                frames
            );
            chain.transport.read_bus_input(
                sequence,
                0,
                2,
                frames,
                &mut left[..frames],
                &mut right[..frames],
            );
            for frame in 0..frames {
                let expected_left = base + frame as f32;
                let expected_right = -expected_left;
                assert_eq!(left[frame], expected_left);
                assert_eq!(right[frame], expected_right);
                assert_eq!(
                    f32::from_bits(
                        chain
                            .transport
                            .input_sample(block, frame * CHANNELS)
                            .load(Ordering::Acquire)
                    ),
                    expected_left
                );
                assert_eq!(
                    f32::from_bits(
                        chain
                            .transport
                            .input_sample(block, frame * CHANNELS + 1)
                            .load(Ordering::Acquire)
                    ),
                    expected_right
                );
            }
        }
    }

    #[test]
    fn bus_publication_without_main_input_keeps_sidechain_and_legacy_silence() {
        const FRAMES: usize = DEFAULT_SANDBOX_BLOCK_FRAMES;
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.bus_inputs = vec![SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        }];
        let input = SandboxBusBuffer::new(1, 2, FRAMES);
        let output = SandboxBusBuffer::new(0, 2, FRAMES);
        for frame in 0..FRAMES {
            input.left()[frame].store(0.25_f32.to_bits(), Ordering::Relaxed);
            input.right()[frame].store((-0.5_f32).to_bits(), Ordering::Relaxed);
        }

        let result = chain.process_bus_buffers_rt_block(
            FRAMES,
            std::slice::from_ref(&input),
            std::slice::from_ref(&output),
        );
        assert!(!result.ready, "first block is the fixed-latency warmup");
        let sequence = chain.input_sequence.load(Ordering::Acquire);
        let block = sequence as usize % SANDBOX_RING_BLOCKS;
        let mut left = [0.0_f32; FRAMES];
        let mut right = [0.0_f32; FRAMES];
        chain
            .transport
            .read_bus_input(sequence, 1, 2, FRAMES, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.25));
        assert!(right.iter().all(|sample| *sample == -0.5));
        assert!(left.iter().zip(&right).all(|(l, r)| l != r));
        assert!(
            (0..FRAMES * CHANNELS).all(|sample| chain
                .transport
                .input_sample(block, sample)
                .load(Ordering::Acquire)
                == 0),
            "legacy stereo input remains silent without a main bus"
        );
        assert!(
            (0..FRAMES * CHANNELS).all(|sample| chain
                .transport
                .bus_input_sample(0, block, sample)
                .load(Ordering::Acquire)
                == 0),
            "sidechain publication must not synthesize a main-bus mirror"
        );
    }

    #[test]
    fn legacy_process_block_still_mirrors_main_bus_input() {
        const FRAMES: usize = 32;
        let chain = SandboxGainChain::local_fallback(0);
        for frame in 0..FRAMES {
            assert!(chain.set_input_frame(frame, frame as f32, -(frame as f32)));
        }

        assert!(!chain.process_block_rt(FRAMES), "first block is warmup");
        let sequence = chain.input_sequence.load(Ordering::Acquire);
        let mut left = [0.0_f32; FRAMES];
        let mut right = [0.0_f32; FRAMES];
        chain
            .transport
            .read_bus_input(sequence, 0, 2, FRAMES, &mut left, &mut right);
        for frame in 0..FRAMES {
            assert_eq!(left[frame], frame as f32);
            assert_eq!(right[frame], -(frame as f32));
        }
    }

    #[cfg(feature = "vst3-child")]
    #[test]
    fn native_latency_publication_clamps_pdc_but_keeps_raw_value() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        publish_vst3_latency(&transport, MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17);
        assert_eq!(
            transport.child_delay_samples().load(Ordering::Acquire),
            MAX_SANDBOX_LATENCY_SAMPLES as u32
        );
        assert_eq!(
            transport.raw_latency_samples().load(Ordering::Acquire),
            MAX_SANDBOX_LATENCY_SAMPLES as u32 + 17
        );
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 1);
        publish_vst3_latency(&transport, 31);
        assert_eq!(transport.child_delay_samples().load(Ordering::Acquire), 31);
        assert_eq!(transport.raw_latency_samples().load(Ordering::Acquire), 31);
        assert_eq!(transport.latency_clamped().load(Ordering::Acquire), 0);
    }

    #[test]
    fn legacy_main_bus_mirrors_both_directions() {
        let chain = SandboxGainChain::local_fallback(0);
        let input = [0.25_f32; DEFAULT_SANDBOX_BLOCK_FRAMES];
        let mut output = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES * CHANNELS];
        let mut interleaved_input = [0.0_f32; DEFAULT_SANDBOX_BLOCK_FRAMES * CHANNELS];
        for frame in 0..DEFAULT_SANDBOX_BLOCK_FRAMES {
            interleaved_input[frame * CHANNELS] = input[frame];
            interleaved_input[frame * CHANNELS + 1] = -input[frame];
        }
        let _ = chain.process_interleaved_block_rt(&interleaved_input, &mut output);
        let mut bus_left = [0.0_f32; 1];
        let mut bus_right = [0.0_f32; 1];
        chain
            .transport
            .read_bus_input(1, 0, 2, 1, &mut bus_left, &mut bus_right);
        assert_eq!(bus_left, [0.25]);
        assert_eq!(bus_right, [-0.25]);
        let mut legacy_left = [0.0_f32; 1];
        let mut legacy_right = [0.0_f32; 1];
        chain
            .transport
            .read_bus_output(1, 0, 2, 1, &mut legacy_left, &mut legacy_right);
        assert_eq!(legacy_left, [0.25]);
        assert_eq!(legacy_right, [-0.25]);
    }

    #[test]
    fn auxiliary_bus_slots_are_isolated_in_the_fixed_mapping() {
        let transport = SandboxTransport::anonymous(0).unwrap();
        let descriptors = vec![SandboxBusDescriptor {
            index: 1,
            direction: SandboxBusDirection::Input,
            role: SandboxBusRole::Sidechain,
            channels: 2,
            active: true,
            name: "Sidechain".to_owned(),
        }];
        transport.initialize_bus_descriptors(&descriptors, &[]);
        transport.write_bus_input(3, 1, 2, 2, Some(&[0.2, 0.3]), Some(&[0.4, 0.5]));
        transport.write_bus_output(3, 1, 2, 2, &[0.6, 0.7], &[0.8, 0.9]);
        let mut left = [0.0; 2];
        let mut right = [0.0; 2];
        transport.read_bus_input(3, 1, 2, 2, &mut left, &mut right);
        assert_eq!(left, [0.2, 0.3]);
        assert_eq!(right, [0.4, 0.5]);
        left.fill(0.0);
        right.fill(0.0);
        transport.read_bus_output(3, 1, 2, 2, &mut left, &mut right);
        assert_eq!(left, [0.6, 0.7]);
        assert_eq!(right, [0.8, 0.9]);
    }
}

#[cfg(test)]
mod sandbox_diagnostic_tests {
    use super::*;

    #[test]
    fn diagnostics_require_the_exact_opt_in_value() {
        assert!(!sandbox_diagnostics_requested(None));
        assert!(!sandbox_diagnostics_requested(Some("")));
        assert!(!sandbox_diagnostics_requested(Some("true")));
        assert!(!sandbox_diagnostics_requested(Some("0")));
        assert!(sandbox_diagnostics_requested(Some("1")));
    }

    #[test]
    fn diagnostic_categories_never_include_plugin_error_text() {
        let plugin_error = SandboxError::SharedMemory("vendor detail must stay private".into());
        let io_error = SandboxError::Io(io::Error::other("private path"));

        assert_eq!(
            sandbox_error_diagnostic_category(&plugin_error, Duration::ZERO),
            "sandbox_error"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&io_error, Duration::ZERO),
            "io_error"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&SandboxError::Unhealthy, Duration::ZERO),
            "unavailable"
        );
        assert_eq!(
            sandbox_error_diagnostic_category(&SandboxError::Unhealthy, SANDBOX_STATE_TIMEOUT),
            "timeout"
        );
        assert_eq!(plugin_state_response_category("ok"), "ok");
        assert_eq!(
            plugin_state_response_category("error vendor path / private state"),
            "plugin_error"
        );
    }
}

#[cfg(test)]
mod editor_close_diagnostic_tests {
    use super::*;

    #[test]
    fn close_categories_are_fixed_and_safe() {
        assert_eq!(editor_close_diagnostic_category("ok"), "ok");
        assert_eq!(
            editor_close_diagnostic_category("error worker_busy"),
            "worker_busy"
        );
        assert_eq!(
            editor_close_diagnostic_category("error worker_timeout"),
            "worker_timeout"
        );
        assert_eq!(
            editor_close_diagnostic_category("error /private/vendor/path"),
            "worker_error"
        );
    }
}

#[cfg(test)]
mod plugin_state_restore_tests {
    use super::*;

    #[test]
    fn component_restore_survives_controller_rejection() {
        assert_eq!(
            parse_state_restore_response("ok controller_state_rejected").unwrap(),
            PluginStateRestoreOutcome::ControllerStateRejected
        );
    }

    #[test]
    fn component_restore_failure_remains_an_error() {
        assert!(parse_state_restore_response("error component state rejected").is_err());
    }
}

#[cfg(test)]
mod bounded_control_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn early_child_exit_is_reported_without_waiting_for_startup_deadline() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 7"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let started = Instant::now();
        let result = read_ready_with_timeout(child, stdin, stdout, Duration::from_secs(30));
        let error = result.unwrap_err().to_string();
        assert!(error.contains("exited before ready"), "{error}");
        assert!(!error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn oversized_line_stops_reading_at_bound_instead_of_allocating_the_stream() {
        let mut source = io::Cursor::new(vec![b'x'; MAX_CONTROL_LINE_BYTES * 4]);
        assert!(read_bounded_line(&mut source).is_err());
        assert_eq!(source.position(), (MAX_CONTROL_LINE_BYTES + 1) as u64);
    }
    #[test]
    fn ready_metadata_can_exceed_small_control_budget_but_remains_bounded() {
        let mut payload = vec![b'x'; MAX_CONTROL_LINE_BYTES * 2];
        payload.push(b'\n');
        assert!(
            read_limited_line(&mut io::Cursor::new(payload), MAX_READY_LINE_BYTES)
                .unwrap()
                .is_some()
        );
        let mut source = io::Cursor::new(vec![b'x'; MAX_READY_LINE_BYTES + 100]);
        assert!(read_limited_line(&mut source, MAX_READY_LINE_BYTES).is_err());
        assert_eq!(source.position(), (MAX_READY_LINE_BYTES + 1) as u64);
    }
}

#[cfg(all(test, windows))]
mod windows_child_containment_tests {
    use super::{contain_child, sandbox_command};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn sandbox_child_has_no_console_and_preserves_piped_stdout() {
        // Observe the child's actual console association instead of checking flags.
        let probe = r#"Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class ConsoleProbe { [DllImport("kernel32.dll")] public static extern IntPtr GetConsoleWindow(); }'; [Console]::WriteLine([ConsoleProbe]::GetConsoleWindow().ToInt64())"#;
        let output = sandbox_command(std::path::Path::new("powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", probe])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("launch console probe");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");
    }

    fn process_alive(pid: u32) -> bool {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
    }

    #[test]
    fn contained_children_die_with_a_killed_supervisor() {
        const CHILD_MARKER: &str = "FLOAT_SANDBOX_CONTAINMENT_SUPERVISOR";
        if std::env::var_os(CHILD_MARKER).is_some() {
            // Supervisor role: start a long-lived plug-in stand-in, contain it,
            // report its pid and wait to be killed.
            let mut child = Command::new("ping")
                .args(["-n", "60", "127.0.0.1"])
                .stdout(Stdio::null())
                .spawn()
                .expect("spawn stand-in");
            contain_child(&child);
            println!("grandchild {}", child.id());
            std::thread::sleep(Duration::from_secs(60));
            let _ = child.kill();
            let _ = child.wait();
            return;
        }

        let mut supervisor = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "windows_child_containment_tests::contained_children_die_with_a_killed_supervisor",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn supervisor");
        let mut reader = BufReader::new(supervisor.stdout.take().unwrap());
        let grandchild = loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "supervisor exited"
            );
            if let Some(pid) = line.trim().strip_prefix("grandchild ") {
                break pid.parse::<u32>().unwrap();
            }
        };
        assert!(process_alive(grandchild));
        supervisor.kill().unwrap();
        supervisor.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_alive(grandchild) {
            assert!(
                Instant::now() < deadline,
                "contained child {grandchild} outlived its supervisor"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod au_stdout_isolation_tests {
    use super::separate_plugin_stdout;
    use std::io::Write;
    use std::process::Command;

    #[test]
    fn au_plugin_stdout_is_redirected_without_moving_protocol_stdout() {
        const CHILD_MARKER: &str = "FLOAT_AU_STDOUT_ISOLATION_CHILD";
        const NOISE: &str = "AU_PLUGIN_STDOUT_NOISE_MARKER";
        const PROTOCOL: &str = "AU_PROTOCOL_STDOUT_MARKER";

        if std::env::var_os(CHILD_MARKER).is_some() {
            let mut protocol = separate_plugin_stdout().expect("split AU stdout");
            println!("{NOISE}");
            // Vendor DLLs write through the C runtime, not Rust's stdout.
            let crt_noise = std::ffi::CString::new(NOISE).expect("marker has no NUL");
            // SAFETY: `puts` reads one NUL-terminated string; `fflush(NULL)`
            // flushes every C stream and takes no other pointer.
            unsafe {
                libc::puts(crt_noise.as_ptr());
                libc::fflush(std::ptr::null_mut());
            }
            writeln!(protocol, "{PROTOCOL}").expect("write protocol marker");
            protocol.flush().expect("flush protocol marker");
            return;
        }

        let output = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "au_stdout_isolation_tests::au_plugin_stdout_is_redirected_without_moving_protocol_stdout",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .output()
            .expect("run isolated stdout child");
        assert!(output.status.success(), "child failed: {:?}", output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stdout.contains(PROTOCOL),
            "protocol missing from stdout: {stdout}"
        );
        assert!(
            stderr.contains(NOISE),
            "plugin noise missing from stderr: {stderr}"
        );
        assert!(
            !stdout.contains(NOISE),
            "plugin noise leaked into stdout: {stdout}"
        );
    }
}

#[cfg(test)]
mod input_event_recovery_tests {
    use super::*;

    fn note(on: bool, channel: u8, key: u8, offset: u32) -> SandboxNoteEvent {
        SandboxNoteEvent {
            channel,
            sample_offset: offset,
            key,
            velocity: if on { 100 } else { 0 },
            note_on: on,
        }
    }

    fn cc(channel: u8, controller: u8, value: u8, offset: u32) -> SandboxMidiEvent {
        SandboxMidiEvent {
            sample_offset: offset,
            data: [0xb0 | channel, controller, value],
        }
    }

    fn publish(chain: &SandboxGainChain) {
        assert!(chain.begin_block(chain.block_frames()));
        let _ = chain.process_block_rt(chain.block_frames());
    }

    fn latest(chain: &SandboxGainChain) -> u64 {
        chain.transport.input_sequence().load(Ordering::Acquire)
    }

    fn held_count(collector: &InputEventCollector) -> u32 {
        collector.held.iter().map(|keys| keys.count_ones()).sum()
    }

    #[test]
    fn skipped_note_off_is_replayed_in_order_before_the_latest_block() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        assert!(chain.push_note_event(note(true, 0, 60, 3)));
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        assert_eq!(collector.midi_events(), &[note_event(0x90, 60, 100, 3)]);
        assert_eq!(held_count(&collector), 1);

        // The child misses blocks 2 and 3 and next sees block 4.
        assert!(chain.push_note_event(note(false, 0, 60, 5)));
        publish(&chain);
        assert!(chain.push_midi_event(cc(0, 1, 42, 9)));
        publish(&chain);
        assert!(chain.push_note_event(note(true, 0, 62, 11)));
        publish(&chain);
        assert_eq!(latest(&chain), 4);

        let stats = collector.collect(&chain.transport, 1, 4);
        assert_eq!(
            collector.midi_events(),
            &[
                note_event(0x80, 60, 0, 0),
                note_event(0xb0, 1, 42, 0),
                note_event(0x90, 62, 100, 11),
            ]
        );
        assert_eq!(
            stats,
            InputCollectStats {
                recovered_blocks: 2,
                lost_blocks: 0,
                dropped_events: 0
            }
        );
        assert_eq!(collector.held[0], 1 << 62);
    }

    fn note_event(status: u8, data1: u8, data2: u8, offset: u32) -> SandboxMidiEvent {
        SandboxMidiEvent {
            sample_offset: offset,
            data: [status, data1, data2],
        }
    }

    #[test]
    fn catch_up_window_recovers_six_blocks_and_releases_on_the_seventh() {
        for (skipped_blocks, recoverable) in [(6_u64, true), (7, false)] {
            let chain = SandboxGainChain::local_fallback(0);
            let mut collector = InputEventCollector::new();
            assert!(chain.push_note_event(note(true, 0, 60, 0)));
            assert!(chain.push_note_event(note(true, 0, 64, 0)));
            publish(&chain);
            collector.collect(&chain.transport, 0, 1);
            assert_eq!(held_count(&collector), 2);

            // Block 2 releases key 60 only; key 64 stays held in the source.
            assert!(chain.push_note_event(note(false, 0, 60, 0)));
            publish(&chain);
            for _ in 1..skipped_blocks {
                publish(&chain);
            }
            publish(&chain);
            let latest = latest(&chain);
            assert_eq!(latest, 2 + skipped_blocks);

            let stats = collector.collect(&chain.transport, 1, latest);
            if recoverable {
                assert_eq!(stats.lost_blocks, 0);
                assert_eq!(stats.recovered_blocks, skipped_blocks);
                assert_eq!(collector.midi_events(), &[note_event(0x80, 60, 0, 0)]);
                assert_eq!(
                    collector.held[0],
                    1 << 64,
                    "key 64 is still legitimately held"
                );
            } else {
                assert_eq!(stats.lost_blocks, 1);
                assert_eq!(stats.recovered_blocks, skipped_blocks - 1);
                // The lost block may have released anything: every delivered
                // note is released explicitly, lowest key first.
                assert_eq!(
                    collector.midi_events(),
                    &[note_event(0x80, 60, 0, 0), note_event(0x80, 64, 0, 0)]
                );
                assert_eq!(held_count(&collector), 0);
            }
        }
    }

    #[test]
    fn a_reused_slot_is_never_read_as_its_previous_generation() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        // Blocks 2..=10; block 9 reuses block 1's slot and carries key 61.
        for sequence in 2..=10_u64 {
            if sequence == 9 {
                assert!(chain.push_note_event(note(true, 0, 61, 0)));
            }
            publish(&chain);
        }
        let mut notes = [note_event(0, 0, 0, 0); MAX_BLOCK_PARAM_EVENTS];
        let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
        assert_eq!(
            chain
                .transport
                .read_input_events(1, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(2, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(3, &mut notes, &mut params),
            None
        );
        assert_eq!(
            chain
                .transport
                .read_input_events(9, &mut notes, &mut params),
            Some((1, 0))
        );

        let stats = collector.collect(&chain.transport, 1, 10);
        assert_eq!(stats.lost_blocks, 2);
        let note_ons = collector
            .midi_events()
            .iter()
            .filter(|event| event.data == [0x90, 61, 100])
            .count();
        assert_eq!(note_ons, 1, "block 9's note must be delivered exactly once");
    }

    #[test]
    fn skipped_parameter_changes_collapse_to_the_last_value() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        let param = |parameter_id, value, sample_offset| SandboxParameterEvent {
            sample_offset,
            parameter_id,
            value,
        };
        assert!(chain.push_parameter_event(param(5, 0.1, 1)));
        assert!(chain.push_parameter_event(param(5, 0.2, 2)));
        assert!(chain.push_parameter_event(param(6, 0.3, 3)));
        publish(&chain);
        assert!(chain.push_parameter_event(param(5, 0.4, 4)));
        publish(&chain);
        assert!(chain.push_parameter_event(param(5, 0.9, 7)));
        publish(&chain);

        collector.collect(&chain.transport, 1, 4);
        let event = |parameter_id, sample_offset, value| InputParamEvent {
            parameter_id,
            sample_offset,
            value,
        };
        assert_eq!(
            collector.parameter_events(),
            &[event(5, 0, 0.4), event(6, 0, 0.3), event(5, 7, 0.9)]
        );
    }

    #[test]
    fn a_full_block_keeps_skipped_releases_and_drops_note_ons_instead() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        for key in 0..10 {
            assert!(chain.push_note_event(note(true, 0, key, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for key in 0..10 {
            assert!(chain.push_note_event(note(false, 0, key, 0)));
        }
        publish(&chain);
        for index in 0..MAX_BLOCK_PARAM_EVENTS {
            let channel = 1 + (index / 128) as u8;
            assert!(chain.push_note_event(note(true, channel, (index % 128) as u8, 1)));
        }
        publish(&chain);

        let stats = collector.collect(&chain.transport, 1, 3);
        let events = collector.midi_events();
        assert_eq!(events.len(), MAX_BLOCK_PARAM_EVENTS);
        for (key, event) in events[..10].iter().enumerate() {
            assert_eq!(*event, note_event(0x80, key as u8, 0, 0));
        }
        assert_eq!(stats.dropped_events, 10);
        assert_eq!(collector.held[0], 0);
        assert_eq!(held_count(&collector), (MAX_BLOCK_PARAM_EVENTS - 10) as u32);
    }

    #[test]
    fn releases_that_do_not_fit_are_owed_to_the_next_block() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        // 384 voices across three channels.
        for channel in 0..2 {
            for key in 0..128 {
                assert!(chain.push_note_event(note(true, channel, key, 0)));
            }
        }
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for key in 0..128 {
            assert!(chain.push_note_event(note(true, 2, key, 0)));
        }
        publish(&chain);
        collector.collect(&chain.transport, 1, 2);
        assert_eq!(held_count(&collector), 384);

        // All Notes Off on every channel: a VST3 plug-in may ignore the CC,
        // so each voice needs an explicit note-off.
        for channel in 0..3 {
            assert!(chain.push_midi_event(cc(channel, 123, 0, 4)));
        }
        publish(&chain);
        let stats = collector.collect(&chain.transport, 2, 3);
        assert_eq!(collector.midi_events().len(), MAX_BLOCK_PARAM_EVENTS);
        let released_now = collector
            .midi_events()
            .iter()
            .filter(|event| event.data[0] & 0xf0 == 0x80)
            .count();
        // CC 123 on channels 0 and 1 fit, each followed by its channel's
        // note-offs; the block is full before channel 2's CC, which is dropped
        // while its 128 note-offs stay owed.
        assert_eq!(released_now, MAX_BLOCK_PARAM_EVENTS - 2);
        assert_eq!(stats.dropped_events, 1);
        let owed = 384 - released_now;
        assert_eq!(held_count(&collector), owed as u32);

        // Owed releases go out first, so re-striking an owed key is ordered
        // after its release instead of being cut by it a block later.
        assert!(chain.push_note_event(note(true, 2, 127, 2)));
        assert!(chain.push_note_event(note(true, 0, 0, 2)));
        publish(&chain);
        let stats = collector.collect(&chain.transport, 3, 4);
        let events = collector.midi_events();
        assert_eq!(events.len(), owed + 2);
        assert!(
            events[..owed]
                .iter()
                .all(|event| event.data[0] & 0xf0 == 0x80)
        );
        assert!(events[..owed].contains(&note_event(0x82, 127, 0, 0)));
        assert_eq!(events[owed], note_event(0x92, 127, 100, 2));
        assert_eq!(events[owed + 1], note_event(0x90, 0, 100, 2));
        assert_eq!(stats.dropped_events, 0);
        assert_eq!(collector.held, {
            let mut held = [0; 16];
            held[0] = 1;
            held[2] = 1 << 127;
            held
        });
    }

    #[test]
    fn unrecoverable_skip_releases_a_held_sustain_pedal() {
        let chain = SandboxGainChain::local_fallback(0);
        let mut collector = InputEventCollector::new();
        assert!(chain.push_midi_event(cc(3, 64, 127, 0)));
        publish(&chain);
        collector.collect(&chain.transport, 0, 1);
        for _ in 0..12 {
            publish(&chain);
        }
        let stats = collector.collect(&chain.transport, 1, 13);
        assert!(stats.lost_blocks > 0);
        assert_eq!(collector.midi_events(), &[note_event(0xb3, 64, 0, 0)]);
    }

    #[test]
    fn input_slots_never_yield_a_mixed_generation_during_concurrent_reuse() {
        let chain = SandboxGainChain::local_fallback(0);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for sequence in 1..=20_000_u64 {
                    // Every event of block `s` encodes `s`.
                    for index in 0..3 {
                        assert!(chain.push_midi_event(SandboxMidiEvent {
                            sample_offset: sequence as u32,
                            data: [0x90, (sequence % 128) as u8, index + 1],
                        }));
                        assert!(chain.push_parameter_event(SandboxParameterEvent {
                            sample_offset: 0,
                            parameter_id: 7,
                            value: sequence as f64,
                        }));
                    }
                    let _ = chain.process_block_rt(16);
                }
                done.store(true, Ordering::Release);
            });
            let mut notes = [note_event(0, 0, 0, 0); MAX_BLOCK_PARAM_EVENTS];
            let mut params = [InputParamEvent::default(); MAX_BLOCK_PARAM_EVENTS];
            let mut validated = 0_u64;
            while !done.load(Ordering::Acquire) {
                let latest = latest(&chain);
                for sequence in latest.saturating_sub(9)..=latest {
                    let Some((note_count, param_count)) =
                        chain
                            .transport
                            .read_input_events(sequence, &mut notes, &mut params)
                    else {
                        continue;
                    };
                    assert_eq!((note_count, param_count), (3, 3), "sequence {sequence}");
                    for (index, event) in notes[..3].iter().enumerate() {
                        assert_eq!(event.sample_offset, sequence as u32);
                        assert_eq!(event.data, [0x90, (sequence % 128) as u8, index as u8 + 1]);
                    }
                    assert!(
                        params[..3]
                            .iter()
                            .all(|param| param.value == sequence as f64)
                    );
                    validated += 1;
                }
            }
            assert!(validated > 0);
        });
    }
}

#[cfg(test)]
mod transport_toggle_tests {
    use super::*;

    #[test]
    fn native_space_presses_cross_the_shared_mapping_exactly_once() {
        let host = SandboxTransport::create(0).unwrap();
        let child = SandboxTransport::open_observer(host.path()).unwrap();
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        child
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(2, Ordering::AcqRel);
        child
            .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
            .fetch_add(1, Ordering::AcqRel);
        assert_eq!(host.take_editor_transport_toggles(8), 3);
        assert_eq!(
            host.take_editor_transport_toggles(8),
            0,
            "a read press is never delivered twice"
        );
        // The counter is outside the gesture ring: it must not look like a capture event.
        assert_eq!(host.editor_event_sequence().load(Ordering::Acquire), 0);
    }

    /// Host policy: at most 8 toggles per tick, the remainder stays in the authoritative counter.
    #[test]
    fn backlog_beyond_the_tick_bound_is_retained_not_dropped() {
        let host = SandboxTransport::create(0).unwrap();
        let child = SandboxTransport::open_observer(host.path()).unwrap();
        let produce = |n: u64| {
            child
                .atomic_u64(EDITOR_TRANSPORT_TOGGLES)
                .fetch_add(n, Ordering::AcqRel);
        };
        produce(17);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 1);
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        produce(17);
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        produce(3); // interleaved producer while 9 are pending: 12 remain
        assert_eq!(host.take_editor_transport_toggles(8), 8);
        assert_eq!(host.take_editor_transport_toggles(8), 4);
        assert_eq!(host.take_editor_transport_toggles(8), 0);
        assert_eq!(
            host.take_editor_transport_toggles(8),
            0,
            "idempotent when empty"
        );
        // u32 boundary with a large (but bounded) max: nothing is truncated, 5 stay queued.
        produce(u64::from(u32::MAX) + 5);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), u32::MAX);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), 5);
        assert_eq!(host.take_editor_transport_toggles(u32::MAX), 0);
    }
}

/// Test-support child entry (feature `native-test-support`, used by the `assembled_space_child`
/// example on its main thread): opens the shared mapping, captures injected Space events in a real
/// native editor window and publishes them with the production publisher.
#[cfg(all(
    feature = "native-test-support",
    target_os = "macos",
    any(feature = "vst3-child", feature = "au-child")
))]
#[doc(hidden)]
pub fn native_space_child_main(path: &str) {
    let observer = SandboxTransport::open_observer(path).expect("child opens shared mapping");
    let content = native_editor::NativeEditor::create_content(200, 120).unwrap();
    let editor = native_editor::NativeEditor::open_hidden_with_resize_callback(
        content,
        200,
        120,
        "assembled-space",
        std::ptr::null_mut(),
        None,
    )
    .unwrap();
    editor.show().unwrap();
    native_editor::NativeEditor::pump_events();
    let command = 1u64 << 20;
    for _ in 0..17 {
        assert!(editor.inject_space_for_test(false, false, 0));
        assert!(editor.inject_space_for_test(true, false, 0));
    }
    // Ignored: modifier Space, and an auto-repeat that does not belong to a captured press.
    assert!(editor.inject_space_for_test(false, false, command));
    assert!(editor.inject_space_for_test(false, true, 0));
    for _ in 0..4 {
        publish_native_transport_toggles(&observer);
    }
}

/// Minimal assembled path: a REAL child process (the example, main thread) opens the shared mapping
/// and a real native editor window; the host drains with the bounded production call.
/// Injected NSEvents through -sendEvent:, not hardware keys; no plug-in or Tauri involved.
#[cfg(all(
    test,
    feature = "native-test-support",
    target_os = "macos",
    any(feature = "vst3-child", feature = "au-child")
))]
mod assembled_native_space_tests {
    use super::*;

    #[test]
    fn child_to_shared_map_to_host_bounded_drain_is_exact() {
        let host = SandboxTransport::create(0).unwrap();
        let exe = std::env::current_exe().unwrap();
        let child = exe
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples/assembled_space_child");
        let status = std::process::Command::new(&child)
            .arg(host.path())
            .status()
            .unwrap_or_else(|e| panic!("spawn {child:?}: {e}"));
        assert!(status.success(), "child process failed: {status:?}");
        let drained: Vec<u32> = (0..5)
            .map(|_| host.take_editor_transport_toggles(8))
            .collect();
        assert_eq!(drained, vec![8, 8, 1, 0, 0]);
        // No gesture-ring event was produced by the captured Space presses.
        assert_eq!(host.editor_event_sequence().load(Ordering::Acquire), 0);
    }
}
