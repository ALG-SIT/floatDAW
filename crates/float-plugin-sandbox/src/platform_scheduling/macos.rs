//! macOS pthread QoS request source for registration at the sandbox unsafe boundary.
//! The readback reports the requested QoS class and relative priority; it does not report kernel priority.
use std::ffi::c_void;
use std::marker::PhantomData;
use std::rc::Rc;

const QOS_CLASS_UNSPECIFIED: u32 = 0x00;
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
const QOS_CLASS_USER_INITIATED: u32 = 0x19;
const QOS_CLASS_DEFAULT: u32 = 0x15;
const QOS_CLASS_UTILITY: u32 = 0x11;
const QOS_CLASS_BACKGROUND: u32 = 0x09;

#[link(name = "System")]
unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_get_qos_class_np(thread: *mut c_void, class: *mut u32, relative: *mut i32) -> i32;
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
}

/// A QoS class requested for the current pthread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestedQos {
    /// Requests interactive user interface scheduling.
    UserInteractive,
    /// Requests user initiated scheduling.
    UserInitiated,
    /// Requests the default scheduling class.
    Default,
    /// Requests utility scheduling.
    Utility,
    /// Requests background scheduling.
    Background,
}
impl RequestedQos {
    const fn raw(self) -> u32 {
        match self {
            Self::UserInteractive => QOS_CLASS_USER_INTERACTIVE,
            Self::UserInitiated => QOS_CLASS_USER_INITIATED,
            Self::Default => QOS_CLASS_DEFAULT,
            Self::Utility => QOS_CLASS_UTILITY,
            Self::Background => QOS_CLASS_BACKGROUND,
        }
    }
}

/// Result of applying or reading back a QoS request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiStatus {
    /// Setter succeeded and getter matched class and relative priority.
    Applied,
    /// The QoS setter returned a native error.
    Rejected,
    /// A getter failed before or after the setter.
    ReadbackFailed,
    /// Getter returned a different class or relative priority.
    ReadbackMismatch,
    /// The current thread had no class that this adapter can restore.
    Unavailable,
}
/// Result of restoring the original thread QoS state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreStatus {
    /// A verified request owns a live restoration guard.
    Pending,
    /// Original class and relative priority were read back after restoration.
    Restored,
    /// Restoration failed or its readback did not match.
    Failed,
    /// No setter changed the thread state.
    NotNeeded,
}
/// Exact QoS class and relative priority returned by pthread getter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosReadback {
    /// SDK QoS class value.
    pub class: u32,
    /// Relative priority returned by the SDK.
    pub relative_priority: i32,
}
/// Typed classification for native API failures; raw SDK status remains in the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureReason {
    /// Initial pthread getter failed.
    InitialReadback,
    /// pthread setter rejected the request.
    Setter,
    /// Getter failed after a successful setter.
    AppliedReadback,
    /// Post-set getter did not match requested values.
    AppliedMismatch,
    /// Restoration setter failed.
    RestoreSetter,
    /// Restoration getter failed or returned different values.
    RestoreReadback,
}
/// Startup and restoration diagnostics for one pthread request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosReport {
    /// QoS class requested by the caller.
    pub requested: RequestedQos,
    /// Original class and relative priority, if the initial getter succeeded.
    pub before: Option<QosReadback>,
    /// Requested class and relative priority after setter invocation.
    pub after: Option<QosReadback>,
    /// Outcome of the request and startup readback.
    pub api_status: ApiStatus,
    /// Typed failure classification, when an operation failed.
    pub failure: Option<FailureReason>,
    /// Exact native status returned by pthread, when available.
    pub native_error: Option<i32>,
    /// Outcome of restoring the original state.
    pub restore_status: RestoreStatus,
    /// Failure classification for restoration, when restoration failed.
    pub restore_failure: Option<FailureReason>,
    /// Exact native status returned while restoring, when available.
    pub restore_error: Option<i32>,
}

/// Safe boundary used to test pthread operations without making real OS calls.
pub trait NativeApi {
    /// Reads the calling thread's requested QoS values.
    fn read(&mut self) -> Result<QosReadback, i32>;
    /// Sets the calling thread's requested QoS values.
    fn set(&mut self, class: u32, relative: i32) -> Result<(), i32>;
}
/// Typed restore error; mismatch has no fabricated operating-system status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreFailure {
    /// The native setter returned this status.
    Setter(i32),
    /// The native getter returned this status.
    Readback(i32),
    /// Getter succeeded but the restored values did not match the original values.
    Mismatch,
}
/// Production implementation of the native API boundary.
pub struct SystemApi;
impl NativeApi for SystemApi {
    fn read(&mut self) -> Result<QosReadback, i32> {
        let mut class = QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: pointers are valid and pthread_self identifies the calling thread.
        let status = unsafe { pthread_get_qos_class_np(pthread_self(), &mut class, &mut relative) };
        if status == 0 {
            Ok(QosReadback {
                class,
                relative_priority: relative,
            })
        } else {
            Err(status)
        }
    }
    fn set(&mut self, class: u32, relative: i32) -> Result<(), i32> {
        // SAFETY: SDK class values are used and this function operates on the calling pthread.
        let status = unsafe { pthread_set_qos_class_self_np(class, relative) };
        if status == 0 { Ok(()) } else { Err(status) }
    }
}

/// Thread-bound capability with verified restoration and one bounded Drop attempt.
/// The `Rc` marker prevents both Send and Sync; unit assertions resolve the actual type.
pub struct MacQosGuard<A: NativeApi = SystemApi> {
    original: QosReadback,
    restored: bool,
    restore_on_drop: bool,
    api: A,
    _thread_bound: PhantomData<Rc<()>>,
}
impl<A: NativeApi> MacQosGuard<A> {
    /// Restores and verifies the exact original class and relative priority.
    pub fn restore(&mut self) -> Result<(), RestoreFailure> {
        if self.restored {
            return Ok(());
        }
        self.api
            .set(self.original.class, self.original.relative_priority)
            .map_err(RestoreFailure::Setter)?;
        let actual = self.api.read().map_err(RestoreFailure::Readback)?;
        if actual != self.original {
            return Err(RestoreFailure::Mismatch);
        }
        self.restored = true;
        Ok(())
    }
}
impl<A: NativeApi> MacQosGuard<A> {
    /// Makes the final observable attempt and disables subsequent destructor retries.
    /// Consuming this guard keeps final diagnostics consistent with actual cleanup.
    pub fn finish(mut self) -> Result<(), RestoreFailure> {
        let result = self.restore();
        self.restore_on_drop = false;
        result
    }
}
impl<A: NativeApi> Drop for MacQosGuard<A> {
    fn drop(&mut self) {
        if self.restore_on_drop && !self.restored {
            let _ = self.restore();
        }
    }
}
/// Result of one QoS request and its same-thread restoration capability.
pub struct QosApplication<A: NativeApi = SystemApi> {
    /// Startup request and readback report.
    pub report: QosReport,
    /// Guard retained on the requesting thread when a setter succeeded.
    pub guard: Option<MacQosGuard<A>>,
}
fn request_with_api<A: NativeApi>(mut api: A, requested: RequestedQos) -> QosApplication<A> {
    let before = match api.read() {
        Ok(v) if v.class != QOS_CLASS_UNSPECIFIED => v,
        Ok(v) => {
            return QosApplication {
                report: QosReport {
                    requested,
                    before: Some(v),
                    after: None,
                    api_status: ApiStatus::Unavailable,
                    failure: None,
                    native_error: None,
                    restore_status: RestoreStatus::NotNeeded,
                    restore_failure: None,
                    restore_error: None,
                },
                guard: None,
            };
        }
        Err(e) => {
            return QosApplication {
                report: QosReport {
                    requested,
                    before: None,
                    after: None,
                    api_status: ApiStatus::ReadbackFailed,
                    failure: Some(FailureReason::InitialReadback),
                    native_error: Some(e),
                    restore_status: RestoreStatus::NotNeeded,
                    restore_failure: None,
                    restore_error: None,
                },
                guard: None,
            };
        }
    };
    if let Err(e) = api.set(requested.raw(), 0) {
        return QosApplication {
            report: QosReport {
                requested,
                before: Some(before),
                after: None,
                api_status: ApiStatus::Rejected,
                failure: Some(FailureReason::Setter),
                native_error: Some(e),
                restore_status: RestoreStatus::NotNeeded,
                restore_failure: None,
                restore_error: None,
            },
            guard: None,
        };
    }
    let actual = api.read();
    let after = actual.as_ref().ok().copied();
    let mut guard = MacQosGuard {
        original: before,
        restored: false,
        restore_on_drop: true,
        api,
        _thread_bound: PhantomData,
    };
    let applied = matches!(actual, Ok(v) if v == QosReadback { class: requested.raw(), relative_priority: 0 });
    if !applied {
        // Restore with the same API instance that applied the request.
        let failure = if actual.is_err() {
            FailureReason::AppliedReadback
        } else {
            FailureReason::AppliedMismatch
        };
        let restore_result = guard.restore();
        return QosApplication {
            report: QosReport {
                requested,
                before: Some(before),
                after,
                api_status: if actual.is_err() {
                    ApiStatus::ReadbackFailed
                } else {
                    ApiStatus::ReadbackMismatch
                },
                failure: Some(failure),
                native_error: actual.err(),
                restore_status: if guard.restored {
                    RestoreStatus::Restored
                } else {
                    RestoreStatus::Failed
                },
                restore_failure: restore_result.err().map(|failure| match failure {
                    RestoreFailure::Setter(_) => FailureReason::RestoreSetter,
                    RestoreFailure::Readback(_) | RestoreFailure::Mismatch => {
                        FailureReason::RestoreReadback
                    }
                }),
                restore_error: restore_result.err().and_then(|failure| match failure {
                    RestoreFailure::Setter(e) | RestoreFailure::Readback(e) => Some(e),
                    RestoreFailure::Mismatch => None,
                }),
            },
            guard: (!guard.restored).then_some(guard),
        };
    }
    QosApplication {
        report: QosReport {
            requested,
            before: Some(before),
            after,
            api_status: ApiStatus::Applied,
            failure: None,
            native_error: None,
            restore_status: RestoreStatus::Pending,
            restore_failure: None,
            restore_error: None,
        },
        guard: Some(guard),
    }
}

/// Applies QoS to the calling pthread using Apple's pthread QoS API.
pub fn request_current_thread(requested: RequestedQos) -> QosApplication {
    request_with_api(SystemApi, requested)
}
/// Returns a stable descriptive name for an SDK QoS class value.
pub const fn qos_class_name(class: u32) -> &'static str {
    match class {
        QOS_CLASS_UNSPECIFIED => "unspecified",
        QOS_CLASS_USER_INTERACTIVE => "user-interactive",
        QOS_CLASS_USER_INITIATED => "user-initiated",
        QOS_CLASS_DEFAULT => "default",
        QOS_CLASS_UTILITY => "utility",
        QOS_CLASS_BACKGROUND => "background",
        _ => "unknown",
    }
}
/// Reads the current pthread's requested class and relative priority.
pub fn read_current_thread() -> Result<QosReadback, i32> {
    SystemApi.read()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeApi {
        reads: VecDeque<Result<QosReadback, i32>>,
        sets: VecDeque<Result<(), i32>>,
        current: QosReadback,
        set_count: Rc<std::cell::Cell<usize>>,
        read_count: Rc<std::cell::Cell<usize>>,
    }
    impl NativeApi for FakeApi {
        fn read(&mut self) -> Result<QosReadback, i32> {
            self.read_count.set(self.read_count.get() + 1);
            self.reads.pop_front().unwrap_or(Ok(self.current))
        }
        fn set(&mut self, class: u32, relative: i32) -> Result<(), i32> {
            self.set_count.set(self.set_count.get() + 1);
            if let Some(result) = self.sets.pop_front() {
                result?;
            }
            self.current = QosReadback {
                class,
                relative_priority: relative,
            };
            Ok(())
        }
    }
    fn api(reads: Vec<Result<QosReadback, i32>>, sets: Vec<Result<(), i32>>) -> FakeApi {
        FakeApi {
            set_count: Rc::new(std::cell::Cell::new(0)),
            read_count: Rc::new(std::cell::Cell::new(0)),
            reads: reads.into(),
            sets: sets.into(),
            current: QosReadback {
                class: QOS_CLASS_USER_INTERACTIVE,
                relative_priority: 0,
            },
        }
    }
    fn before() -> QosReadback {
        QosReadback {
            class: QOS_CLASS_DEFAULT,
            relative_priority: 0,
        }
    }
    #[test]
    fn success_requests_exact_values_and_restores_exact_values() {
        let fake = api(
            vec![
                Ok(before()),
                Ok(QosReadback {
                    class: QOS_CLASS_USER_INTERACTIVE,
                    relative_priority: 0,
                }),
                Ok(before()),
            ],
            vec![],
        );
        let mut result = request_with_api(fake, RequestedQos::UserInteractive);
        assert_eq!(result.report.api_status, ApiStatus::Applied);
        assert_eq!(
            result.report.after.unwrap(),
            QosReadback {
                class: QOS_CLASS_USER_INTERACTIVE,
                relative_priority: 0
            }
        );
        assert_eq!(result.guard.as_mut().unwrap().restore(), Ok(()));
    }
    #[test]
    fn initial_getter_and_setter_fail_without_claiming_restoration() {
        let initial = api(vec![Err(71)], vec![]);
        let report = request_with_api(initial, RequestedQos::UserInteractive).report;
        assert_eq!(report.failure, Some(FailureReason::InitialReadback));
        assert_eq!(report.restore_status, RestoreStatus::NotNeeded);
        let setter = api(vec![Ok(before())], vec![Err(13)]);
        let report = request_with_api(setter, RequestedQos::UserInteractive).report;
        assert_eq!(report.api_status, ApiStatus::Rejected);
        assert_eq!(report.restore_status, RestoreStatus::NotNeeded);
    }
    #[test]
    fn post_set_read_failure_and_mismatch_keep_cleanup_guard_when_restore_fails() {
        let read_failure = api(vec![Ok(before()), Err(72), Err(73)], vec![Ok(()), Err(74)]);
        let result = request_with_api(read_failure, RequestedQos::UserInteractive);
        assert_eq!(result.report.failure, Some(FailureReason::AppliedReadback));
        assert!(result.guard.is_some());
        let mismatch = api(
            vec![Ok(before()), Ok(before()), Ok(before())],
            vec![Ok(()), Ok(())],
        );
        let result = request_with_api(mismatch, RequestedQos::UserInteractive);
        assert_eq!(result.report.failure, Some(FailureReason::AppliedMismatch));
    }
    #[test]
    fn v3_immediate_restore_failure_is_precisely_classified() {
        for (sets, reads, expected, error) in [
            (
                vec![Ok(()), Err(74)],
                vec![Ok(before()), Err(72)],
                FailureReason::RestoreSetter,
                Some(74),
            ),
            (
                vec![Ok(()), Ok(())],
                vec![Ok(before()), Err(72), Err(73)],
                FailureReason::RestoreReadback,
                Some(73),
            ),
            (
                vec![Ok(()), Ok(())],
                vec![
                    Ok(before()),
                    Err(72),
                    Ok(QosReadback {
                        class: QOS_CLASS_UTILITY,
                        relative_priority: 0,
                    }),
                ],
                FailureReason::RestoreReadback,
                None,
            ),
        ] {
            let result = request_with_api(api(reads, sets), RequestedQos::UserInteractive);
            assert_eq!(result.report.restore_status, RestoreStatus::Failed);
            assert_eq!(result.report.restore_failure, Some(expected));
            assert_eq!(result.report.restore_error, error);
            assert!(result.guard.is_some());
        }
    }

    #[test]
    fn v3_guard_is_neither_send_nor_sync_with_resolvable_positive_controls() {
        fn require_send_sync<T: Send + Sync>() {}
        require_send_sync::<SystemApi>();
        require_send_sync::<QosReadback>();
        {
            trait AmbiguousIfSend<A> {
                fn check() {}
            }
            impl<T: ?Sized> AmbiguousIfSend<()> for T {}
            impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}
            let _ = <MacQosGuard<SystemApi> as AmbiguousIfSend<_>>::check;
        }
        {
            trait AmbiguousIfSync<A> {
                fn check() {}
            }
            impl<T: ?Sized> AmbiguousIfSync<()> for T {}
            impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}
            let _ = <MacQosGuard<SystemApi> as AmbiguousIfSync<_>>::check;
        }
    }

    #[test]
    fn v3_no_setter_for_unspecified_or_initial_getter_error() {
        for initial in [
            Ok(QosReadback {
                class: QOS_CLASS_UNSPECIFIED,
                relative_priority: 0,
            }),
            Err(71),
        ] {
            let fake = api(vec![initial], vec![]);
            let calls = fake.set_count.clone();
            let result = request_with_api(fake, RequestedQos::UserInteractive);
            assert_eq!(calls.get(), 0);
            assert!(result.guard.is_none());
            assert_eq!(result.report.after, None);
            assert_eq!(result.report.restore_status, RestoreStatus::NotNeeded);
            assert_eq!(result.report.native_error, initial.err());
            assert_eq!(
                result.report.api_status,
                if initial.is_err() {
                    ApiStatus::ReadbackFailed
                } else {
                    ApiStatus::Unavailable
                }
            );
        }
        let fake = api(vec![Ok(before())], vec![Err(13)]);
        let calls = fake.set_count.clone();
        let result = request_with_api(fake, RequestedQos::UserInteractive);
        assert_eq!(calls.get(), 1);
        assert_eq!(result.report.failure, Some(FailureReason::Setter));
        assert_eq!(result.report.native_error, Some(13));
        assert_eq!(result.report.restore_status, RestoreStatus::NotNeeded);
        assert!(result.guard.is_none());
    }

    #[test]
    fn v3_post_set_getter_class_and_relative_failures_restore_exact_baseline() {
        let original = QosReadback {
            class: QOS_CLASS_DEFAULT,
            relative_priority: -3,
        };
        for actual in [
            Err(72),
            Ok(before()),
            Ok(QosReadback {
                class: QOS_CLASS_USER_INTERACTIVE,
                relative_priority: -1,
            }),
        ] {
            let fake = api(vec![Ok(original), actual], vec![]);
            let calls = fake.set_count.clone();
            let result = request_with_api(fake, RequestedQos::UserInteractive);
            assert_eq!(
                result.report.failure,
                Some(if actual.is_err() {
                    FailureReason::AppliedReadback
                } else {
                    FailureReason::AppliedMismatch
                })
            );
            assert_eq!(result.report.native_error, actual.err());
            assert_eq!(result.report.after, actual.ok());
            assert_eq!(result.report.restore_status, RestoreStatus::Restored);
            assert_eq!(result.report.restore_error, None);
            assert_eq!(result.report.restore_failure, None);
            assert!(result.guard.is_none());
            assert_eq!(calls.get(), 2);
        }
    }

    #[test]
    fn v3_restore_failure_matrix_retry_success_and_verified_idempotence() {
        let applied = QosReadback {
            class: QOS_CLASS_USER_INTERACTIVE,
            relative_priority: 0,
        };
        let original = QosReadback {
            class: QOS_CLASS_DEFAULT,
            relative_priority: -3,
        };
        for (sets, reads, expected) in [
            (
                vec![Ok(()), Err(74)],
                vec![Ok(original), Ok(applied)],
                RestoreFailure::Setter(74),
            ),
            (
                vec![],
                vec![Ok(original), Ok(applied), Err(73)],
                RestoreFailure::Readback(73),
            ),
            (
                vec![],
                vec![Ok(original), Ok(applied), Ok(applied)],
                RestoreFailure::Mismatch,
            ),
            (
                vec![],
                vec![Ok(original), Ok(applied), Ok(before())],
                RestoreFailure::Mismatch,
            ),
        ] {
            let fake = api(reads, sets);
            let calls = fake.set_count.clone();
            let reads = fake.read_count.clone();
            let mut result = request_with_api(fake, RequestedQos::UserInteractive);
            let guard = result.guard.as_mut().unwrap();
            assert_eq!(guard.restore(), Err(expected));
            assert_eq!(guard.restore(), Ok(()));
            assert_eq!(guard.api.current, original);
            let counts = (calls.get(), reads.get());
            assert_eq!(guard.restore(), Ok(()));
            drop(result);
            assert_eq!(
                (calls.get(), reads.get()),
                counts,
                "verified restoration is idempotent, including Drop"
            );
        }
    }

    #[test]
    fn v3_explicit_failure_then_destructor_retry_is_bounded_and_same_thread() {
        let fake = api(vec![Ok(before())], vec![Ok(()), Err(74), Ok(())]);
        let calls = fake.set_count.clone();
        let mut result = request_with_api(fake, RequestedQos::UserInteractive);
        assert_eq!(
            result.guard.as_mut().unwrap().restore(),
            Err(RestoreFailure::Setter(74))
        );
        drop(result);
        assert_eq!(calls.get(), 3, "request, explicit failure, one Drop retry");
    }

    #[test]
    fn v3_finish_reports_last_attempt_without_hidden_drop_success() {
        for succeed in [true, false] {
            let fake = api(
                vec![Ok(before())],
                vec![
                    Ok(()),
                    Err(74),
                    if succeed { Ok(()) } else { Err(75) },
                    Ok(()),
                ],
            );
            let calls = fake.set_count.clone();
            let mut guard = request_with_api(fake, RequestedQos::UserInteractive)
                .guard
                .unwrap();
            assert_eq!(guard.restore(), Err(RestoreFailure::Setter(74)));
            assert_eq!(
                guard.finish(),
                if succeed {
                    Ok(())
                } else {
                    Err(RestoreFailure::Setter(75))
                }
            );
            assert_eq!(
                calls.get(),
                3,
                "finish consumed the guard; no unreported fourth attempt"
            );
        }
    }
}
