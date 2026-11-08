//! macOS Mach time-constraint (real-time) policy for DSP worker threads.
//!
//! This is the policy CoreAudio uses for its own IOProc threads. It is distinct from
//! pthread QoS (`macos.rs`) and from Apple Audio Workgroups (`os_workgroup_join`), which
//! this module does not implement. The guard restores `THREAD_STANDARD_POLICY` on the
//! creating thread.
use std::marker::PhantomData;
use std::rc::Rc;

const THREAD_STANDARD_POLICY: u32 = 1;
const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;
/// Kernel lower bound for time-constraint computation (about 50 us); smaller values are rejected.
const MIN_COMPUTATION_NS: u64 = 50_000;
/// Upper bound the kernel accepts for computation and constraint (about 50 ms).
const MAX_CONSTRAINT_NS: u64 = 50_000_000;

#[repr(C)]
#[derive(Default)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[link(name = "System")]
unsafe extern "C" {
    fn pthread_self() -> *mut std::ffi::c_void;
    fn pthread_mach_thread_np(thread: *mut std::ffi::c_void) -> u32;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    fn thread_policy_set(thread: u32, flavor: u32, policy_info: *const i32, count: u32) -> i32;
    fn thread_policy_get(
        thread: u32,
        flavor: u32,
        policy_info: *mut i32,
        count: *mut u32,
        get_default: *mut u32,
    ) -> i32;
}

/// Period, computation and constraint, in nanoseconds, of a time-constraint request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeConstraint {
    /// Nominal period between work arrivals (the audio callback period).
    pub period_ns: u64,
    /// CPU time needed within each period.
    pub computation_ns: u64,
    /// Latest completion offset within each period.
    pub constraint_ns: u64,
}

impl TimeConstraint {
    /// Derives a worker policy from the callback period: workers only help inside the
    /// callback's adoption window, so they need at most half the period and must finish
    /// by three quarters of it. Values are clamped to the kernel-accepted range.
    pub fn for_callback_period(period_ns: u64) -> Self {
        let period_ns = period_ns.clamp(MIN_COMPUTATION_NS * 2, MAX_CONSTRAINT_NS);
        let computation_ns = (period_ns / 2).max(MIN_COMPUTATION_NS);
        let constraint_ns = (period_ns / 4 * 3).max(computation_ns);
        Self {
            period_ns,
            computation_ns,
            constraint_ns,
        }
    }
}

/// Outcome of a time-constraint request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeConstraintStatus {
    /// The setter succeeded and readback reports the time-constraint policy.
    Applied,
    /// `thread_policy_set` returned the contained `kern_return_t`.
    Rejected(i32),
    /// The setter succeeded but the readback failed or reported the default policy.
    ReadbackFailed(i32),
    /// The Mach timebase could not be read.
    TimebaseUnavailable(i32),
}

/// Restoration failure of the time-constraint guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeConstraintRestoreFailure {
    /// The standard-policy setter returned this status.
    Setter(i32),
    /// Readback still reported a non-default time-constraint policy.
    StillTimeConstrained,
}

/// Thread-bound time-constraint capability. Not `Send`/`Sync`: the Mach thread port is
/// the creating thread's, and restoration must happen there.
pub struct MacTimeConstraintGuard {
    numer: u32,
    denom: u32,
    restored: bool,
    restore_on_drop: bool,
    _thread_bound: PhantomData<Rc<()>>,
}

fn current_thread() -> u32 {
    // SAFETY: pthread_self identifies the calling thread; the returned port is not owned
    // (no reference is added), so it must not be deallocated.
    unsafe { pthread_mach_thread_np(pthread_self()) }
}

fn to_abs(ns: u64, numer: u32, denom: u32) -> u32 {
    let abs = u128::from(ns) * u128::from(denom) / u128::from(numer.max(1));
    u32::try_from(abs).unwrap_or(u32::MAX)
}

fn set_time_constraint(policy: TimeConstraint, numer: u32, denom: u32) -> Result<(), i32> {
    let info = [
        to_abs(policy.period_ns, numer, denom) as i32,
        to_abs(policy.computation_ns, numer, denom) as i32,
        to_abs(policy.constraint_ns, numer, denom) as i32,
        1, // preemptible
    ];
    // SAFETY: `info` is a valid thread_time_constraint_policy_data_t of COUNT integers for
    // the calling thread's port.
    let status = unsafe {
        thread_policy_set(
            current_thread(),
            THREAD_TIME_CONSTRAINT_POLICY,
            info.as_ptr(),
            THREAD_TIME_CONSTRAINT_POLICY_COUNT,
        )
    };
    if status == 0 { Ok(()) } else { Err(status) }
}

/// Returns `Ok(true)` when the calling thread currently has a non-default time constraint.
fn read_is_time_constrained() -> Result<bool, i32> {
    let mut info = [0_i32; 4];
    let mut count = THREAD_TIME_CONSTRAINT_POLICY_COUNT;
    let mut get_default = 0_u32;
    // SAFETY: buffers are valid for COUNT integers and the port is the calling thread's.
    let status = unsafe {
        thread_policy_get(
            current_thread(),
            THREAD_TIME_CONSTRAINT_POLICY,
            info.as_mut_ptr(),
            &mut count,
            &mut get_default,
        )
    };
    if status == 0 {
        Ok(get_default == 0)
    } else {
        Err(status)
    }
}

impl MacTimeConstraintGuard {
    /// Re-applies the policy for a new callback period on the owning thread.
    pub fn retune(&mut self, policy: TimeConstraint) -> Result<(), i32> {
        if self.restored {
            return Ok(());
        }
        set_time_constraint(policy, self.numer, self.denom)
    }

    /// Restores the standard (timeshare) policy and verifies it by readback.
    pub fn restore(&mut self) -> Result<(), TimeConstraintRestoreFailure> {
        if self.restored {
            return Ok(());
        }
        let no_data = 0_i32;
        // SAFETY: THREAD_STANDARD_POLICY takes zero integers; the pointer is valid anyway.
        let status =
            unsafe { thread_policy_set(current_thread(), THREAD_STANDARD_POLICY, &no_data, 0) };
        if status != 0 {
            return Err(TimeConstraintRestoreFailure::Setter(status));
        }
        if read_is_time_constrained() == Ok(true) {
            return Err(TimeConstraintRestoreFailure::StillTimeConstrained);
        }
        self.restored = true;
        Ok(())
    }

    /// Final restoration attempt; disables the destructor retry.
    pub fn finish(mut self) -> Result<(), TimeConstraintRestoreFailure> {
        let result = self.restore();
        self.restore_on_drop = false;
        result
    }
}

impl Drop for MacTimeConstraintGuard {
    fn drop(&mut self) {
        if self.restore_on_drop && !self.restored {
            let _ = self.restore();
        }
    }
}

/// Result of a time-constraint request on the calling thread.
pub struct TimeConstraintApplication {
    /// Request outcome.
    pub status: TimeConstraintStatus,
    /// Guard retained on the requesting thread whenever the setter succeeded.
    pub guard: Option<MacTimeConstraintGuard>,
}

/// Applies the Mach time-constraint policy to the calling thread.
pub fn request_current_thread(policy: TimeConstraint) -> TimeConstraintApplication {
    let mut timebase = MachTimebaseInfo::default();
    // SAFETY: valid out-pointer.
    let status = unsafe { mach_timebase_info(&mut timebase) };
    if status != 0 || timebase.numer == 0 || timebase.denom == 0 {
        return TimeConstraintApplication {
            status: TimeConstraintStatus::TimebaseUnavailable(status),
            guard: None,
        };
    }
    if let Err(status) = set_time_constraint(policy, timebase.numer, timebase.denom) {
        return TimeConstraintApplication {
            status: TimeConstraintStatus::Rejected(status),
            guard: None,
        };
    }
    let guard = MacTimeConstraintGuard {
        numer: timebase.numer,
        denom: timebase.denom,
        restored: false,
        restore_on_drop: true,
        _thread_bound: PhantomData,
    };
    let status = match read_is_time_constrained() {
        Ok(true) => TimeConstraintStatus::Applied,
        Ok(false) => TimeConstraintStatus::ReadbackFailed(0),
        Err(status) => TimeConstraintStatus::ReadbackFailed(status),
    };
    TimeConstraintApplication {
        status,
        guard: Some(guard),
    }
}

/// Reports whether the calling thread currently runs under a time-constraint policy.
pub fn current_thread_is_time_constrained() -> Result<bool, i32> {
    read_is_time_constrained()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_is_clamped_and_ordered() {
        let policy = TimeConstraint::for_callback_period(10_666_666);
        assert_eq!(policy.computation_ns, 5_333_333);
        assert!(policy.computation_ns <= policy.constraint_ns);
        assert!(policy.constraint_ns <= policy.period_ns);
        let tiny = TimeConstraint::for_callback_period(1);
        assert!(tiny.computation_ns >= MIN_COMPUTATION_NS);
        assert!(tiny.constraint_ns <= tiny.period_ns);
        let huge = TimeConstraint::for_callback_period(u64::MAX);
        assert!(huge.period_ns <= MAX_CONSTRAINT_NS);
    }

    #[test]
    fn real_thread_applies_and_restores_time_constraint() {
        std::thread::spawn(|| {
            assert_eq!(current_thread_is_time_constrained(), Ok(false));
            let application =
                request_current_thread(TimeConstraint::for_callback_period(10_666_666));
            assert_eq!(application.status, TimeConstraintStatus::Applied);
            assert_eq!(current_thread_is_time_constrained(), Ok(true));
            let mut guard = application.guard.unwrap();
            guard
                .retune(TimeConstraint::for_callback_period(2_666_666))
                .unwrap();
            assert_eq!(current_thread_is_time_constrained(), Ok(true));
            guard.finish().unwrap();
            assert_eq!(current_thread_is_time_constrained(), Ok(false));
        })
        .join()
        .unwrap();
    }
}
