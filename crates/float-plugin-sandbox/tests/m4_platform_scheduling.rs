//! Durable native QoS tests; imports the production source without registering a provider.
#![deny(missing_docs)]

#[cfg(target_os = "macos")]
#[path = "../src/platform_scheduling/macos.rs"]
pub mod native;

#[cfg(target_os = "macos")]
#[test]
fn owned_worker_user_interactive_reads_restores_and_unwinds() {
    use native::*;
    let main_before =
        read_current_thread().expect("main getter failed: target profile unqualified");
    std::thread::spawn(|| {
        let owner = std::thread::current().id();
        let original = read_current_thread().expect("worker initial getter failed");
        let mut outer = request_current_thread(RequestedQos::Utility);
        assert_eq!(outer.report.api_status, ApiStatus::Applied, "Utility baseline unavailable/error: {:?}", outer.report);
        let utility = QosReadback { class: 0x11, relative_priority: 0 };
        assert_eq!(outer.report.before, Some(original));
        assert_eq!(outer.report.after, Some(utility));
        assert_eq!(read_current_thread(), Ok(utility));
        let inner = request_current_thread(RequestedQos::UserInteractive);
        let interactive = QosReadback { class: 0x21, relative_priority: 0 };
        assert_eq!(inner.report.api_status, ApiStatus::Applied, "UserInteractive unavailable/error: {:?}", inner.report);
        assert_eq!(inner.report.requested, RequestedQos::UserInteractive);
        assert_eq!(inner.report.before, Some(utility));
        assert_eq!(inner.report.after, Some(interactive));
        assert_ne!(inner.report.before, inner.report.after);
        let actual = read_current_thread().expect("applied getter failed");
        assert_eq!(actual, interactive);
        drop(inner);
        let restored = read_current_thread().expect("restored getter failed");
        assert_eq!(restored, utility);
        let unwind = std::panic::catch_unwind(|| {
            let application = request_current_thread(RequestedQos::UserInteractive);
            assert_eq!(application.report.api_status, ApiStatus::Applied);
            let _guard = application.guard.expect("applied requires guard");
            panic!("deterministic owned-worker unwind");
        });
        assert!(unwind.is_err());
        assert_eq!(std::thread::current().id(), owner);
        assert_eq!(read_current_thread(), Ok(utility));
        assert_eq!(outer.guard.as_mut().unwrap().restore(), Ok(()));
        assert_eq!(read_current_thread(), Ok(original));
        drop(outer);
        assert_eq!(read_current_thread(), Ok(original));
        println!("native_owned_worker before={original:?} baseline={utility:?} requested=UserInteractive applied={actual:?} inner_restored={restored:?} outer_restored={original:?} same_thread=true unwind_restored=true");
    }).join().expect("native target profile qualification failed");
    assert_eq!(
        read_current_thread(),
        Ok(main_before),
        "main thread QoS changed"
    );
    println!("native_main_unchanged={main_before:?}");
}
