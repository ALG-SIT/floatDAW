//! Calibrated allocation and deallocation checks for physical instruments.
mod support;
use support::{CASES, physical};
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
fn events_and_audio_do_not_allocate_or_deallocate() {
    #[cfg(debug_assertions)]
    {
        let allocated = Box::new(7_u64);
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| drop(std::hint::black_box(allocated)));
        assert!(
            assert_no_alloc::violation_count() > 0,
            "deallocation detector calibration"
        );
        assert_no_alloc::reset_violation_count();
        let mut value = None;
        assert_no_alloc::assert_no_alloc(|| value = Some(Box::new(std::hint::black_box(7_u64))));
        assert!(
            assert_no_alloc::violation_count() > 0,
            "allocation detector calibration"
        );
        drop(value);
        assert_no_alloc::reset_violation_count();
    }
    for case in CASES {
        physical::realtime(case);
    }
    #[cfg(debug_assertions)]
    assert_eq!(assert_no_alloc::violation_count(), 0);
}
