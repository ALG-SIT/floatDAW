//! Native VST3 editor gesture bridge regression checks.

// Link the library so its native dependencies (ole32 on Windows) come along
// with the bridge archive these probes call directly.
#[cfg(float_vst3_sdk_bridge)]
use float_vst3 as _;

#[cfg(float_vst3_sdk_bridge)]
#[test]
fn content_scaling_distinguishes_absence_rejection_and_acknowledgement() {
    #[link(name = "float_vst3_bridge", kind = "static")]
    unsafe extern "C" {
        fn float_vst3_test_content_scale_negotiation() -> i32;
    }
    // SAFETY: the bridge uses a stack mock view and balances interface references.
    assert_eq!(unsafe { float_vst3_test_content_scale_negotiation() }, 1);
}

#[cfg(float_vst3_sdk_bridge)]
#[test]
fn bare_edits_and_interleaved_explicit_gestures_have_complete_ids() {
    // MSVC links its C++ runtime implicitly; Apple needs libc++ named.
    #[cfg_attr(target_vendor = "apple", link(name = "c++", kind = "dylib"))]
    unsafe extern "C" {}

    #[link(name = "float_vst3_bridge", kind = "static")]
    unsafe extern "C" {
        fn float_vst3_test_editor_gesture_sequence() -> i32;
    }

    // SAFETY: the bridge probe uses a local handler and a fixed stack event buffer.
    assert_eq!(unsafe { float_vst3_test_editor_gesture_sequence() }, 1);
}

#[cfg(float_vst3_sdk_bridge)]
#[test]
fn controller_restore_echo_filter_preserves_boundaries_and_other_parameters() {
    // MSVC links its C++ runtime implicitly; Apple needs libc++ named.
    #[cfg_attr(target_vendor = "apple", link(name = "c++", kind = "dylib"))]
    unsafe extern "C" {}

    #[link(name = "float_vst3_bridge", kind = "static")]
    unsafe extern "C" {
        fn float_vst3_test_editor_echo_filter_scope() -> i32;
    }

    // SAFETY: the bridge probe uses a local handler and a fixed stack event buffer.
    assert_eq!(unsafe { float_vst3_test_editor_echo_filter_scope() }, 1);
}

#[cfg(float_vst3_sdk_bridge)]
#[test]
fn duplicate_begin_keeps_one_decodable_gesture_lifecycle() {
    // MSVC links its C++ runtime implicitly; Apple needs libc++ named.
    #[cfg_attr(target_vendor = "apple", link(name = "c++", kind = "dylib"))]
    unsafe extern "C" {}

    #[link(name = "float_vst3_bridge", kind = "static")]
    unsafe extern "C" {
        fn float_vst3_test_duplicate_begin_converges() -> i32;
    }

    // SAFETY: the bridge probe uses a local handler and a fixed stack event buffer.
    assert_eq!(unsafe { float_vst3_test_duplicate_begin_converges() }, 1);
}
