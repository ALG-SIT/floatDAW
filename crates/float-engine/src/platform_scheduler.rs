//! Safe scheduling request seam and fixed-size lifecycle reporting for worker threads.

use std::sync::Arc;

/// Scheduling level requested by a worker at its own startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SchedulingLevel {
    /// macOS user interactive QoS request. This is a best-effort class request.
    MacOsUserInteractive = 1,
    /// Windows MMCSS Pro Audio task request. This is not a deadline guarantee.
    WindowsProAudio = 2,
    /// macOS Mach time-constraint (real-time) policy, the policy class of CoreAudio's
    /// own IOProc threads. Distinct from QoS and from Apple Audio Workgroup membership.
    MacOsTimeConstraint = 3,
}

/// Classified outcome of the platform scheduling request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SchedulingReason {
    /// The pool has no scheduling request.
    NotRequested = 0,
    /// No native provider is connected to this build.
    ProviderUnavailable = 1,
    /// The native API denied the request.
    PermissionDenied = 2,
    /// A native call or readback failed.
    NativeFailure = 3,
    /// The provider confirmed the requested level.
    Applied = 4,
}
/// Status of the operating-system request and any readback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ApiInvocationStatus {
    /// No platform API was called.
    NotInvoked = 0,
    /// A platform scheduling request was attempted.
    Invoked = 1,
    /// A platform API readback matched the requested setting.
    ReadbackConfirmed = 2,
    /// A platform request was made but readback was unavailable.
    ReadbackUnavailable = 3,
    /// Only the initial getter ran; no scheduling setter was called.
    ReadbackOnly = 4,
}
/// Lifecycle state of the thread-bound scheduling capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RestorationStatus {
    /// The provider made no state change that needs restoration.
    NotRequired = 0,
    /// The worker still owns a live scheduling guard.
    Pending = 1,
    /// The provider restored the prior thread state.
    Restored = 2,
    /// The provider could not restore the prior thread state.
    Failed = 3,
}

/// Allocation-free snapshot of one worker's scheduling request and restoration lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulingReport {
    /// Requested scheduling mode, if configured.
    pub requested: Option<SchedulingLevel>,
    /// Exact requested mode confirmed by the OS API readback, when available.
    pub effective: Option<SchedulingLevel>,
    /// Why the request was or was not applied.
    pub reason: SchedulingReason,
    /// Whether the provider invoked and read back an OS API.
    pub api_invocation: ApiInvocationStatus,
    /// Native OS error code, if the provider returned one.
    pub native_error: Option<u32>,
    /// Whether the request state was restored when the worker exited.
    pub restoration: RestorationStatus,
    /// Native error from restoring the worker's prior state.
    pub restoration_error: Option<u32>,
}

impl SchedulingReport {
    /// Describes a build without a connected native scheduling provider.
    pub const fn unavailable(requested: Option<SchedulingLevel>) -> Self {
        Self {
            requested,
            effective: None,
            reason: if requested.is_some() {
                SchedulingReason::ProviderUnavailable
            } else {
                SchedulingReason::NotRequested
            },
            api_invocation: ApiInvocationStatus::NotInvoked,
            native_error: None,
            restoration: RestorationStatus::NotRequired,
            restoration_error: None,
        }
    }
}

/// Restoration failure without inventing native status codes for readback mismatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestorationFailure {
    /// Exact status returned by the native API.
    Native(u32),
    /// Readback succeeded but did not match the original state.
    ReadbackMismatch,
}

/// Thread-bound native capability created by the provider on its owning worker.
pub trait SchedulingGuard {
    /// Restore the prior OS state on the creating worker thread.
    fn restore(&mut self) -> Result<(), RestorationFailure>;

    /// Re-applies the scheduling request for a new callback period, on the owning worker.
    /// Providers without period-dependent parameters ignore it.
    fn retune(&mut self, _callback_ns: u64) {}

    /// Consumes the capability with at most one final restoration attempt.
    /// Implementations must destroy native ownership before returning, with no hidden
    /// subsequent Drop retry. The result describes the last observable cleanup attempt.
    fn finish(self: Box<Self>) -> Result<(), RestorationFailure>;
}

/// Native scheduling response. `guard` must stay on the worker until its loop exits.
pub struct SchedulingApplication {
    /// Request and API readback captured during worker startup.
    pub report: SchedulingReport,
    /// Thread-bound capability retained through the worker loop, when applied.
    pub guard: Option<Box<dyn SchedulingGuard>>,
}

/// Safe injection boundary for native providers and deterministic lifecycle tests.
pub trait SchedulingProvider: Send + Sync + 'static {
    /// Makes a request on the calling worker and returns its thread-bound guard.
    fn request(&self, level: SchedulingLevel) -> SchedulingApplication;
}

#[cfg(not(target_os = "macos"))]
struct UnavailableProvider;
#[cfg(not(target_os = "macos"))]
impl SchedulingProvider for UnavailableProvider {
    fn request(&self, level: SchedulingLevel) -> SchedulingApplication {
        SchedulingApplication {
            report: SchedulingReport::unavailable(Some(level)),
            guard: None,
        }
    }
}

#[cfg(target_os = "macos")]
struct SandboxMacProvider;

#[cfg(target_os = "macos")]
struct SandboxMacGuard(float_plugin_sandbox::MacQosGuard);

#[cfg(target_os = "macos")]
fn map_restore_failure(error: float_plugin_sandbox::MacQosRestoreFailure) -> RestorationFailure {
    use float_plugin_sandbox::MacQosRestoreFailure;
    match error {
        MacQosRestoreFailure::Setter(status) | MacQosRestoreFailure::Readback(status) => {
            RestorationFailure::Native(status as u32)
        }
        MacQosRestoreFailure::Mismatch => RestorationFailure::ReadbackMismatch,
    }
}

#[cfg(target_os = "macos")]
impl SchedulingGuard for SandboxMacGuard {
    fn restore(&mut self) -> Result<(), RestorationFailure> {
        self.0.restore().map_err(map_restore_failure)
    }
    fn finish(self: Box<Self>) -> Result<(), RestorationFailure> {
        self.0.finish().map_err(map_restore_failure)
    }
}

#[cfg(target_os = "macos")]
struct SandboxMacTimeConstraintGuard(float_plugin_sandbox::MacTimeConstraintGuard);

#[cfg(target_os = "macos")]
fn map_time_constraint_restore_failure(
    error: float_plugin_sandbox::MacTimeConstraintRestoreFailure,
) -> RestorationFailure {
    use float_plugin_sandbox::MacTimeConstraintRestoreFailure;
    match error {
        MacTimeConstraintRestoreFailure::Setter(status) => {
            RestorationFailure::Native(status as u32)
        }
        MacTimeConstraintRestoreFailure::StillTimeConstrained => {
            RestorationFailure::ReadbackMismatch
        }
    }
}

#[cfg(target_os = "macos")]
impl SchedulingGuard for SandboxMacTimeConstraintGuard {
    fn retune(&mut self, callback_ns: u64) {
        // A failed retune keeps the previously applied (still real-time) policy.
        let _ = self
            .0
            .retune(float_plugin_sandbox::MacTimeConstraint::for_callback_period(callback_ns));
    }
    fn restore(&mut self) -> Result<(), RestorationFailure> {
        self.0
            .restore()
            .map_err(map_time_constraint_restore_failure)
    }
    fn finish(self: Box<Self>) -> Result<(), RestorationFailure> {
        self.0.finish().map_err(map_time_constraint_restore_failure)
    }
}

/// Nominal period used until the first live callback reports its real period.
#[cfg(target_os = "macos")]
const NOMINAL_TIME_CONSTRAINT_PERIOD_NS: u64 = 512 * 1_000_000_000 / 48_000;

#[cfg(target_os = "macos")]
fn request_macos_time_constraint() -> SchedulingApplication {
    use float_plugin_sandbox::MacTimeConstraintStatus as Status;
    let level = SchedulingLevel::MacOsTimeConstraint;
    let native = float_plugin_sandbox::request_macos_worker_time_constraint(
        float_plugin_sandbox::MacTimeConstraint::for_callback_period(
            NOMINAL_TIME_CONSTRAINT_PERIOD_NS,
        ),
    );
    let (reason, api_invocation, native_error) = match native.status {
        Status::Applied => (
            SchedulingReason::Applied,
            ApiInvocationStatus::ReadbackConfirmed,
            None,
        ),
        Status::Rejected(status) if matches!(status, 1 | 13) => (
            SchedulingReason::PermissionDenied,
            ApiInvocationStatus::Invoked,
            Some(status as u32),
        ),
        Status::Rejected(status) => (
            SchedulingReason::NativeFailure,
            ApiInvocationStatus::Invoked,
            Some(status as u32),
        ),
        Status::ReadbackFailed(status) => (
            SchedulingReason::NativeFailure,
            ApiInvocationStatus::ReadbackUnavailable,
            (status != 0).then_some(status as u32),
        ),
        Status::TimebaseUnavailable(status) => (
            SchedulingReason::NativeFailure,
            ApiInvocationStatus::NotInvoked,
            (status != 0).then_some(status as u32),
        ),
    };
    let guard = native.guard;
    SchedulingApplication {
        report: SchedulingReport {
            requested: Some(level),
            effective: (reason == SchedulingReason::Applied).then_some(level),
            reason,
            api_invocation,
            native_error,
            restoration: if guard.is_some() {
                RestorationStatus::Pending
            } else {
                RestorationStatus::NotRequired
            },
            restoration_error: None,
        },
        guard: guard.map(|guard| {
            Box::new(SandboxMacTimeConstraintGuard(guard)) as Box<dyn SchedulingGuard>
        }),
    }
}

#[cfg(target_os = "macos")]
fn map_macos_report(
    report: float_plugin_sandbox::MacQosReport,
    level: SchedulingLevel,
) -> SchedulingReport {
    use float_plugin_sandbox::{MacQosApiStatus, MacQosFailureReason, MacQosRestoreStatus};
    let denied = matches!(report.native_error, Some(1 | 13));
    let (reason, api_invocation) = match report.api_status {
        MacQosApiStatus::Applied => (
            SchedulingReason::Applied,
            ApiInvocationStatus::ReadbackConfirmed,
        ),
        MacQosApiStatus::Rejected if denied => (
            SchedulingReason::PermissionDenied,
            ApiInvocationStatus::Invoked,
        ),
        MacQosApiStatus::Rejected => (
            SchedulingReason::NativeFailure,
            ApiInvocationStatus::Invoked,
        ),
        MacQosApiStatus::ReadbackFailed
            if report.failure == Some(MacQosFailureReason::InitialReadback) =>
        {
            (
                SchedulingReason::NativeFailure,
                ApiInvocationStatus::ReadbackOnly,
            )
        }
        MacQosApiStatus::ReadbackFailed | MacQosApiStatus::ReadbackMismatch => (
            SchedulingReason::NativeFailure,
            ApiInvocationStatus::ReadbackUnavailable,
        ),
        MacQosApiStatus::Unavailable => (
            SchedulingReason::ProviderUnavailable,
            ApiInvocationStatus::ReadbackOnly,
        ),
    };
    let restoration = match report.restore_status {
        MacQosRestoreStatus::NotNeeded => RestorationStatus::NotRequired,
        MacQosRestoreStatus::Pending => RestorationStatus::Pending,
        MacQosRestoreStatus::Restored => RestorationStatus::Restored,
        MacQosRestoreStatus::Failed => RestorationStatus::Failed,
    };
    SchedulingReport {
        requested: Some(level),
        effective: (reason == SchedulingReason::Applied).then_some(level),
        reason,
        api_invocation,
        native_error: report.native_error.map(|status| status as u32),
        restoration,
        restoration_error: report.restore_error.map(|status| status as u32),
    }
}

#[cfg(target_os = "macos")]
impl SchedulingProvider for SandboxMacProvider {
    fn request(&self, level: SchedulingLevel) -> SchedulingApplication {
        use float_plugin_sandbox::MacRequestedQos;
        if level == SchedulingLevel::MacOsTimeConstraint {
            return request_macos_time_constraint();
        }
        if level != SchedulingLevel::MacOsUserInteractive {
            return SchedulingApplication {
                report: SchedulingReport::unavailable(Some(level)),
                guard: None,
            };
        }
        let native =
            float_plugin_sandbox::request_macos_worker_qos(MacRequestedQos::UserInteractive);
        SchedulingApplication {
            report: map_macos_report(native.report, level),
            guard: native
                .guard
                .map(|guard| Box::new(SandboxMacGuard(guard)) as Box<dyn SchedulingGuard>),
        }
    }
}

pub(crate) fn default_provider() -> Arc<dyn SchedulingProvider> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(SandboxMacProvider)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(UnavailableProvider)
    }
}

/// Compatibility result retained for existing callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulingResult {
    /// This build has no connected native provider.
    Unsupported,
    /// The OS denied the request.
    PermissionDenied,
    /// The requested level was confirmed by the provider.
    /// The provider confirmed the exact requested level.
    Applied {
        /// Confirmed scheduling level.
        level: SchedulingLevel,
    },
}

impl SchedulingResult {
    pub(crate) const fn to_atomic_code(self) -> u8 {
        match self {
            Self::Unsupported => 0,
            Self::PermissionDenied => 1,
            Self::Applied {
                level: SchedulingLevel::MacOsUserInteractive,
            } => 2,
            Self::Applied {
                level: SchedulingLevel::WindowsProAudio,
            } => 3,
            Self::Applied {
                level: SchedulingLevel::MacOsTimeConstraint,
            } => 4,
        }
    }
    pub(crate) const fn from_atomic_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Unsupported),
            1 => Some(Self::PermissionDenied),
            2 => Some(Self::Applied {
                level: SchedulingLevel::MacOsUserInteractive,
            }),
            3 => Some(Self::Applied {
                level: SchedulingLevel::WindowsProAudio,
            }),
            4 => Some(Self::Applied {
                level: SchedulingLevel::MacOsTimeConstraint,
            }),
            _ => None,
        }
    }
}

/// Legacy compatibility wrapper, always Unsupported; it cannot retain a thread-bound guard.
pub fn request_current_thread(_level: SchedulingLevel) -> SchedulingResult {
    SchedulingResult::Unsupported
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_is_explicit_and_does_not_claim_an_api_call() {
        let report = SchedulingReport::unavailable(Some(SchedulingLevel::MacOsUserInteractive));
        assert_eq!(report.reason, SchedulingReason::ProviderUnavailable);
        assert_eq!(report.api_invocation, ApiInvocationStatus::NotInvoked);
        assert_eq!(report.restoration, RestorationStatus::NotRequired);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod adapter_tests {
    use super::*;
    use float_plugin_sandbox::{
        MacQosApiStatus as Api, MacQosFailureReason as Failure, MacQosReport, MacQosRestoreFailure,
        MacQosRestoreStatus as Restore, MacRequestedQos,
    };
    fn report(api_status: Api, failure: Option<Failure>, restore_status: Restore) -> MacQosReport {
        MacQosReport {
            requested: MacRequestedQos::UserInteractive,
            before: None,
            after: None,
            api_status,
            failure,
            native_error: Some(71),
            restore_status,
            restore_failure: None,
            restore_error: None,
        }
    }
    #[test]
    fn initial_getter_only_never_claims_setter_or_restoration() {
        let mapped = map_macos_report(
            report(
                Api::ReadbackFailed,
                Some(Failure::InitialReadback),
                Restore::NotNeeded,
            ),
            SchedulingLevel::MacOsUserInteractive,
        );
        assert_eq!(mapped.api_invocation, ApiInvocationStatus::ReadbackOnly);
        assert_eq!(mapped.restoration, RestorationStatus::NotRequired);
        assert_eq!(mapped.native_error, Some(71));
        assert_eq!(mapped.effective, None);
    }
    #[test]
    fn native_restore_outcomes_and_exact_errors_survive_mapping() {
        for (native, expected) in [
            (Restore::NotNeeded, RestorationStatus::NotRequired),
            (Restore::Pending, RestorationStatus::Pending),
            (Restore::Restored, RestorationStatus::Restored),
            (Restore::Failed, RestorationStatus::Failed),
        ] {
            let mut input = report(Api::ReadbackFailed, Some(Failure::AppliedReadback), native);
            input.restore_error = Some(74);
            let mapped = map_macos_report(input, SchedulingLevel::MacOsUserInteractive);
            assert_eq!(mapped.restoration, expected);
            assert_eq!(
                mapped.api_invocation,
                ApiInvocationStatus::ReadbackUnavailable
            );
            assert_eq!(mapped.restoration_error, Some(74));
        }
        assert_eq!(
            map_restore_failure(MacQosRestoreFailure::Setter(74)),
            RestorationFailure::Native(74)
        );
        assert_eq!(
            map_restore_failure(MacQosRestoreFailure::Readback(73)),
            RestorationFailure::Native(73)
        );
        assert_eq!(
            map_restore_failure(MacQosRestoreFailure::Mismatch),
            RestorationFailure::ReadbackMismatch
        );
        assert_eq!(
            map_restore_failure(MacQosRestoreFailure::Setter(-1)),
            RestorationFailure::Native(u32::MAX)
        );
    }
    #[test]
    fn rejected_unavailable_and_applied_are_distinct() {
        for status in [1, 13, 71] {
            let mut input = report(Api::Rejected, Some(Failure::Setter), Restore::NotNeeded);
            input.native_error = Some(status);
            let mapped = map_macos_report(input, SchedulingLevel::MacOsUserInteractive);
            assert_eq!(
                mapped.reason,
                if status == 71 {
                    SchedulingReason::NativeFailure
                } else {
                    SchedulingReason::PermissionDenied
                }
            );
            assert_eq!(mapped.api_invocation, ApiInvocationStatus::Invoked);
            assert_eq!(mapped.effective, None);
        }
        let mapped = map_macos_report(
            report(Api::Unavailable, None, Restore::NotNeeded),
            SchedulingLevel::MacOsUserInteractive,
        );
        assert_eq!(mapped.reason, SchedulingReason::ProviderUnavailable);
        assert_eq!(mapped.restoration, RestorationStatus::NotRequired);
        assert_eq!(mapped.api_invocation, ApiInvocationStatus::ReadbackOnly);
        let mapped = map_macos_report(
            report(Api::Applied, None, Restore::Pending),
            SchedulingLevel::MacOsUserInteractive,
        );
        assert_eq!(
            mapped.effective,
            Some(SchedulingLevel::MacOsUserInteractive)
        );
        assert_eq!(
            mapped.api_invocation,
            ApiInvocationStatus::ReadbackConfirmed
        );
    }
    #[test]
    fn patched_default_is_native_but_legacy_wrapper_stays_unsupported() {
        let _ = default_provider();
        assert_eq!(
            request_current_thread(SchedulingLevel::MacOsUserInteractive),
            SchedulingResult::Unsupported
        );
        for code in 0..5 {
            assert_eq!(
                SchedulingResult::from_atomic_code(code)
                    .unwrap()
                    .to_atomic_code(),
                code
            );
        }
    }

    #[test]
    fn macos_provider_applies_and_restores_time_constraint_on_its_thread() {
        std::thread::spawn(|| {
            let application = SandboxMacProvider.request(SchedulingLevel::MacOsTimeConstraint);
            assert_eq!(application.report.reason, SchedulingReason::Applied);
            assert_eq!(
                application.report.effective,
                Some(SchedulingLevel::MacOsTimeConstraint)
            );
            assert_eq!(
                application.report.api_invocation,
                ApiInvocationStatus::ReadbackConfirmed
            );
            assert_eq!(
                float_plugin_sandbox::macos_thread_is_time_constrained(),
                Ok(true)
            );
            let mut guard = application.guard.unwrap();
            guard.retune(2_666_666);
            assert_eq!(
                float_plugin_sandbox::macos_thread_is_time_constrained(),
                Ok(true)
            );
            guard.finish().unwrap();
            assert_eq!(
                float_plugin_sandbox::macos_thread_is_time_constrained(),
                Ok(false)
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn macos_provider_keeps_windows_level_explicitly_unsupported() {
        let application = SandboxMacProvider.request(SchedulingLevel::WindowsProAudio);
        assert_eq!(
            application.report.requested,
            Some(SchedulingLevel::WindowsProAudio)
        );
        assert_eq!(application.report.effective, None);
        assert_eq!(
            application.report.reason,
            SchedulingReason::ProviderUnavailable
        );
        assert_eq!(
            application.report.api_invocation,
            ApiInvocationStatus::NotInvoked
        );
        assert!(application.guard.is_none());
    }
}
