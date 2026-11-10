//! Cross-process audio doorbell OS boundary. All resource setup is non-RT.
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

// Commands do not ring the bell: this bounds command/health/parent/heartbeat
// polling latency to 3 ms (plus scheduler delay), even when audio is stopped.
pub(super) const TIMEOUT: Duration = Duration::from_millis(3);

#[cfg(windows)]
pub(super) fn event_name(session: u64) -> String {
    format!("Local\\FloatAudio-{session:016x}")
}

pub(super) struct Primitive {
    #[cfg(target_os = "macos")]
    api: Option<MacApi>,
    #[cfg(windows)]
    event: windows_sys::Win32::Foundation::HANDLE,
}

impl Primitive {
    pub(super) fn new(_session: u64, _create: bool) -> std::io::Result<Self> {
        Ok(Self {
            #[cfg(target_os = "macos")]
            api: mac_api(),
            #[cfg(windows)]
            event: {
                use windows_sys::Win32::System::Threading::{
                    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE,
                };
                // The event name is passed by the host in the child's environment.
                // Observers/tests can derive the same name from the shared path.
                let derived = event_name(_session);
                let passed = if _create {
                    None
                } else {
                    std::env::var("FLOAT_SANDBOX_WAKE_EVENT").ok()
                };
                if passed.as_ref().is_some_and(|name| name != &derived) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "sandbox wake event identity mismatch",
                    ));
                }
                let name: Vec<u16> = passed
                    .as_ref()
                    .unwrap_or(&derived)
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                // SAFETY: name is NUL-terminated and valid for each call; the host
                // creates an auto-reset event before launching the child.
                let handle = unsafe {
                    if _create {
                        CreateEventW(std::ptr::null(), 0, 0, name.as_ptr())
                    } else {
                        OpenEventW(
                            EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                            0,
                            name.as_ptr(),
                        )
                    }
                };
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                handle
            },
        })
    }

    pub(super) fn available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.api.is_some()
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            true
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            false
        }
    }

    pub(super) fn wait(&self, word: &AtomicU32, expected: u32) {
        #[cfg(target_os = "macos")]
        if let Some(api) = self.api {
            // SAFETY: aligned shared atomic outlives the bounded wait; ABI matches
            // public os/os_sync_wait_on_address.h. SHARED=1, OS_CLOCK_MACH_ABSOLUTE_TIME=32.
            unsafe {
                (api.wait)(
                    word.as_ptr().cast(),
                    u64::from(expected),
                    4,
                    1,
                    32,
                    TIMEOUT.as_nanos() as u64,
                );
            }
        }
        #[cfg(target_os = "linux")]
        {
            let timeout = libc::timespec {
                tv_sec: 0,
                tv_nsec: TIMEOUT.as_nanos() as _,
            };
            // SAFETY: aligned shared atomic and valid timespec live through syscall.
            // Deliberately no FUTEX_PRIVATE_FLAG: host and child use different mappings.
            unsafe {
                libc::syscall(
                    libc::SYS_futex,
                    word.as_ptr(),
                    libc::FUTEX_WAIT,
                    expected,
                    &timeout,
                    std::ptr::null::<u32>(),
                    0,
                );
            }
        }
        #[cfg(windows)]
        if word.load(Ordering::SeqCst) == expected {
            // SAFETY: owned event remains open throughout the bounded wait. Unlike
            // WaitOnAddress, this named kernel event works across processes and
            // retains a signal delivered just before WaitForSingleObject.
            unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObject(
                    self.event,
                    TIMEOUT.as_millis() as u32,
                );
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        let _ = (word, expected);
    }

    // Exactly one non-blocking wake syscall, no locks, allocation, lazy init or retry.
    pub(super) fn wake(&self, word: &AtomicU32) {
        #[cfg(target_os = "macos")]
        if let Some(api) = self.api {
            // SAFETY: same aligned, live shared word and SHARED flag as wait.
            unsafe {
                (api.wake)(word.as_ptr().cast(), 4, 1);
            }
        }
        #[cfg(target_os = "linux")]
        // SAFETY: live aligned shared atomic. Wake at most one child worker.
        unsafe {
            libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAKE, 1);
        }
        #[cfg(windows)]
        {
            let _ = word;
            // SAFETY: event is owned by this transport until drop.
            unsafe {
                windows_sys::Win32::System::Threading::SetEvent(self.event);
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        let _ = word;
    }
}

#[cfg(windows)]
// SAFETY: kernel event handles permit concurrent wait/signal from any thread;
// ownership stays with Primitive and Drop only runs after all borrows end.
unsafe impl Send for Primitive {}
#[cfg(windows)]
// SAFETY: same kernel event contract as Send; no mutable user-space state.
unsafe impl Sync for Primitive {}
#[cfg(windows)]
impl Drop for Primitive {
    fn drop(&mut self) {
        // SAFETY: uniquely owned handle is closed exactly once.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.event);
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) struct LocalWake {
    api: MacApi,
    bell: AtomicU32,
    waiter: AtomicU32,
    pending: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "macos")]
impl LocalWake {
    pub(super) fn new() -> Option<Self> {
        mac_api().map(|api| Self {
            api,
            bell: AtomicU32::new(0),
            waiter: AtomicU32::new(0),
            pending: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(super) fn begin_pass(&self) {
        self.pending.swap(false, Ordering::Acquire);
    }

    pub(super) fn notify(&self) {
        self.pending.store(true, Ordering::Release);
        self.bell.fetch_add(1, Ordering::SeqCst);
        if self.waiter.swap(0, Ordering::SeqCst) != 0 {
            // SAFETY: this process-local aligned word remains alive in Service;
            // size 4 and flags 0 match the private wait below. No lazy resolution.
            unsafe {
                (self.api.wake)(self.bell.as_ptr().cast(), 4, 0);
            }
        }
    }

    pub(super) fn wait(&self, timeout: Duration) {
        let expected = self.bell.load(Ordering::SeqCst);
        self.waiter.store(1, Ordering::SeqCst);
        if !self.pending.load(Ordering::Acquire) && self.bell.load(Ordering::SeqCst) == expected {
            // SAFETY: live aligned process-local atomic, public os_sync ABI;
            // private flag 0 and Mach absolute-time clock 32. Bounded wait only.
            unsafe {
                (self.api.wait)(
                    self.bell.as_ptr().cast(),
                    u64::from(expected),
                    4,
                    0,
                    32,
                    timeout.as_nanos() as u64,
                );
            }
        }
        self.waiter.store(0, Ordering::SeqCst);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod local_wake_tests {
    use super::*;

    #[test]
    fn private_notification_covers_each_enrollment_boundary() {
        for boundary in 0..4 {
            let Some(kick) = LocalWake::new() else { return };
            kick.begin_pass();
            if boundary == 0 {
                kick.notify();
            }
            let expected = kick.bell.load(Ordering::SeqCst);
            if boundary == 1 {
                kick.notify();
            }
            kick.waiter.store(1, Ordering::SeqCst);
            if boundary == 2 {
                kick.notify();
            }
            let pending = kick.pending.load(Ordering::Acquire);
            if boundary == 3 {
                kick.notify();
            }
            assert!(pending || kick.bell.load(Ordering::SeqCst) != expected);
        }
    }

    #[test]
    fn private_notification_behind_scan_survives_until_next_pass() {
        let Some(kick) = LocalWake::new() else { return };
        kick.begin_pass();
        for _ in 0..64 {
            kick.notify();
        }
        assert!(kick.pending.load(Ordering::Acquire));
        kick.begin_pass();
        assert!(!kick.pending.load(Ordering::Acquire));
        kick.notify();
        assert!(kick.pending.load(Ordering::Acquire));
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct MacApi {
    wait: unsafe extern "C" fn(*mut std::ffi::c_void, u64, usize, u32, u32, u64) -> i32,
    wake: unsafe extern "C" fn(*mut std::ffi::c_void, usize, u32) -> i32,
}

#[cfg(target_os = "macos")]
fn mac_api() -> Option<MacApi> {
    static API: std::sync::OnceLock<Option<MacApi>> = std::sync::OnceLock::new();
    *API.get_or_init(|| {
        // SAFETY: these are public 14.4+ symbols with signatures from the SDK.
        // Resolve only during transport setup; older supported macOS falls back
        // to IdleBackoff, without a hard deployment-target link dependency.
        unsafe {
            let wait = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"os_sync_wait_on_address_with_timeout".as_ptr(),
            );
            let wake = libc::dlsym(libc::RTLD_DEFAULT, c"os_sync_wake_by_address_any".as_ptr());
            if wait.is_null() || wake.is_null() {
                return None;
            }
            Some(MacApi {
                wait: std::mem::transmute::<
                    *mut std::ffi::c_void,
                    unsafe extern "C" fn(*mut std::ffi::c_void, u64, usize, u32, u32, u64) -> i32,
                >(wait),
                wake: std::mem::transmute::<
                    *mut std::ffi::c_void,
                    unsafe extern "C" fn(*mut std::ffi::c_void, usize, u32) -> i32,
                >(wake),
            })
        }
    })
}

/// Publish after input_sequence Release. The SeqCst bell operations and waiter
/// store/swap form a single total order. A publication before advertisement is
/// seen by the child's bell snapshot/recheck; one after advertisement either
/// changes the expected word (compare-and-wait returns) or wakes an enrolled
/// waiter. Windows retains the event signal across the final check/wait gap.
pub(super) fn publish(primitive: &Primitive, bell: &AtomicU32, waiter: &AtomicU32) -> bool {
    bell.fetch_add(1, Ordering::SeqCst);
    if waiter.swap(0, Ordering::SeqCst) != 0 {
        primitive.wake(bell);
        true
    } else {
        false
    }
}

pub(super) fn prepare(
    bell: &AtomicU32,
    waiter: &AtomicU32,
    sequence: &std::sync::atomic::AtomicU64,
    last: u64,
) -> Option<u32> {
    let expected = bell.load(Ordering::SeqCst);
    waiter.store(1, Ordering::SeqCst);
    if sequence.load(Ordering::Acquire) != last {
        waiter.store(0, Ordering::SeqCst);
        None
    } else {
        Some(expected)
    }
}
