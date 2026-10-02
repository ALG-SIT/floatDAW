//! Native AU editor gesture bridge regression checks.

#[cfg(target_os = "macos")]
#[test]
fn repeated_bare_value_changes_receive_distinct_complete_gestures() {
    #[link(name = "float_au_cocoa_view", kind = "static")]
    unsafe extern "C" {
        fn float_au_test_synthetic_gesture_sequence() -> i32;
    }

    // SAFETY: the probe uses a local listener and a fixed stack event buffer.
    assert_eq!(unsafe { float_au_test_synthetic_gesture_sequence() }, 1);
}
