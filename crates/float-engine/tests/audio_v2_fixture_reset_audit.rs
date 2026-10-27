//! Allocation audit for the fixture child's actual delay reset seam.
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
fn fixture_reset_does_not_allocate_or_free() {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        let allocation = std::hint::black_box(Vec::<u8>::with_capacity(32));
        drop(allocation);
    });
    assert!(
        assert_no_alloc::violation_count() >= 2,
        "audit must detect allocation and free"
    );
    float_plugin_sandbox::audit_fixture_delay_reset(|reset| {
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(reset);
        assert_eq!(
            assert_no_alloc::violation_count(),
            0,
            "reset allocated or freed"
        );
    });
}
