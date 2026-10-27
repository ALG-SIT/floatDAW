use super::*;

fn plan(parameter_id: u32) -> PreparedAutomationEvents {
    prepare_automation(&[AutomationSegment {
        parameter_id,
        start: 0,
        end: 256,
        from: 0.125,
        to: 0.875,
        curve: AutomationCurve::Power(2.0),
    }])
    .unwrap()
}

fn plan_with_boundary(parameter_id: u32) -> PreparedAutomationEvents {
    prepare_automation_bounded(
        &[AutomationSegment {
            parameter_id,
            start: 0,
            end: 256,
            from: 0.125,
            to: 0.875,
            curve: AutomationCurve::Power(2.0),
        }],
        &[128],
        256,
        &[],
        DEFAULT_AUTOMATION_CAPACITY,
    )
    .unwrap()
}

fn queue_prepared(processor: &mut Vst3Processor, events: &PreparedAutomationEvents) {
    processor.clear_parameter_changes();
    processor.apply_prepared_automation(events).unwrap();
}

fn queue_256() -> PreparedAutomationEvents {
    let segments = (0..256)
        .map(|id| AutomationSegment {
            parameter_id: id,
            start: 0,
            end: 1,
            from: 0.0,
            to: 0.5,
            curve: AutomationCurve::Power(2.0),
        })
        .collect::<Vec<_>>();
    let events = prepare_automation(&segments).unwrap();
    assert_eq!(events.points().len(), 256);
    events
}

#[derive(Debug, Clone, Copy)]
enum Mutation {
    Add,
    Set,
    Restore,
    MappedCc,
    EditorRestore,
    EditorControllerState,
    EditorComponentState,
    ProcessorState,
    ProcessorComponentState,
    EditorRestart,
    ViewRestore,
}

fn mutate(processor: &mut Vst3Processor, mutation: Mutation) -> Result<(), Vst3Error> {
    let editor = processor.editor_host();
    match mutation {
        Mutation::Add => processor.add_parameter_change(4, 255, 0.9),
        Mutation::Set => processor.set_parameter_normalized(4, 0.9),
        Mutation::Restore => processor.restore_parameter_normalized(4, 0.9),
        Mutation::MappedCc => processor.add_midi_event(255, 0xb0, 1, 127).map(|_| ()),
        Mutation::EditorRestore => editor.restore_parameter_normalized(4, 0.9),
        Mutation::EditorControllerState => editor.set_controller_component_state(&[1]),
        Mutation::EditorComponentState => editor.set_component_state(&[1]),
        Mutation::ProcessorState => processor.set_state(&[1]),
        Mutation::ProcessorComponentState => processor.set_component_state(&[1]),
        Mutation::EditorRestart => editor.restart_component(),
        Mutation::ViewRestore => {
            let view = editor
                .create_view()
                .expect("fallback creates a real view handle");
            view.restore_parameter_normalized(4, 0.9)
        }
    }
}

fn prepared_then_legacy_case(mutation: Mutation) {
    let events = plan_with_boundary(4);
    let mut processor = ffi::test_support::processor();
    queue_prepared(&mut processor, &events);
    let before = ffi::test_support::snapshot(&processor);
    assert!(mutate(&mut processor, mutation).is_err(), "{mutation:?}");
    assert_eq!(
        ffi::test_support::snapshot(&processor),
        before,
        "{mutation:?}"
    );
}

fn legacy_then_prepared_case(mutation: Mutation) {
    let events = plan_with_boundary(4);
    let mut processor = ffi::test_support::processor();
    processor.clear_parameter_changes();
    let before_legacy = ffi::test_support::snapshot(&processor);
    assert!(mutate(&mut processor, mutation).is_ok(), "{mutation:?}");
    let after_legacy = ffi::test_support::snapshot(&processor);
    assert!(
        after_legacy.ffi_calls > before_legacy.ffi_calls,
        "legacy FFI was not reached: {mutation:?}"
    );
    assert!(
        after_legacy.parameters.len() > before_legacy.parameters.len(),
        "legacy FFI did not mutate parameter storage: {mutation:?}"
    );
    assert_eq!(
        after_legacy.admission, 0,
        "legacy mutation must publish Unknown: {mutation:?}"
    );
    assert!(
        after_legacy
            .observed_admission
            .iter()
            .all(|state| *state == 0),
        "legacy write observed stale admission: {mutation:?}"
    );
    assert!(
        processor.apply_prepared_automation(&events).is_err(),
        "{mutation:?}"
    );
    assert_eq!(
        ffi::test_support::snapshot(&processor),
        after_legacy,
        "prepared rejection changed native snapshot: {mutation:?}"
    );
}

macro_rules! mixing_cases {
    ($($prepared_first:ident, $legacy_first:ident, $mutation:ident;)+) => {$ (
        #[test]
        fn $prepared_first() { prepared_then_legacy_case(Mutation::$mutation); }
        #[test]
        fn $legacy_first() { legacy_then_prepared_case(Mutation::$mutation); }
    )+};
}

mixing_cases! {
    prepared_then_add, add_then_prepared, Add;
    prepared_then_set, set_then_prepared, Set;
    prepared_then_restore, restore_then_prepared, Restore;
    prepared_then_mapped_cc, mapped_cc_then_prepared, MappedCc;
    prepared_then_editor_restore, editor_restore_then_prepared, EditorRestore;
    prepared_then_editor_controller_state, editor_controller_state_then_prepared, EditorControllerState;
    prepared_then_editor_component_state, editor_component_state_then_prepared, EditorComponentState;
    prepared_then_processor_state, processor_state_then_prepared, ProcessorState;
    prepared_then_processor_component_state, processor_component_state_then_prepared, ProcessorComponentState;
    prepared_then_editor_restart, editor_restart_then_prepared, EditorRestart;
    prepared_then_view_restore, view_restore_then_prepared, ViewRestore;
}

#[test]
fn prepared_power_curve_matches_all_256_native_tuples_and_publishes_ownership_first() {
    let events = plan(9);
    let expected: Vec<_> = (0..256)
        .map(|sample| {
            let t = sample as f64 / 255.0;
            (9, sample, 0.125 + (0.875 - 0.125) * t.powf(2.0))
        })
        .collect();
    let normalized_points: Vec<_> = events
        .points()
        .iter()
        .map(|&(id, offset, value)| (id, offset, value))
        .collect();
    assert_eq!(normalized_points, expected);
    let mut processor = ffi::test_support::processor();
    queue_prepared(&mut processor, &events);
    let snapshot = ffi::test_support::snapshot(&processor);
    assert_eq!(snapshot.parameters, normalized_points);
    assert_eq!(snapshot.observed_admission, vec![2; 256]);
    assert_eq!(snapshot.admission, 2);
    assert_eq!(snapshot.dropped, 0);
}

#[test]
fn native_fake_storage_accepts_exactly_256_distinct_queues_without_drops() {
    let events = queue_256();
    let mut processor = ffi::test_support::processor();
    queue_prepared(&mut processor, &events);
    let snapshot = ffi::test_support::snapshot(&processor);
    assert_eq!(snapshot.parameters, events.points());
    assert_eq!(snapshot.parameters.len(), 256);
    assert_eq!(snapshot.dropped, 0);
    assert_eq!(snapshot.observed_admission, vec![2; 256]);
}

#[test]
fn prepared_then_new_id_256_is_rejected_without_native_change() {
    let events = queue_256();
    let mut processor = ffi::test_support::processor();
    queue_prepared(&mut processor, &events);
    let before = ffi::test_support::snapshot(&processor);
    assert!(processor.add_parameter_change(256, 0, 0.9).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), before);
}

#[test]
fn legacy_new_id_256_reaches_ffi_and_prepared_queue_is_rejected_without_native_change() {
    let events = queue_256();
    let mut processor = ffi::test_support::processor();
    processor.clear_parameter_changes();
    let before_legacy = ffi::test_support::snapshot(&processor);
    processor.add_parameter_change(256, 0, 0.9).unwrap();
    let after_legacy = ffi::test_support::snapshot(&processor);
    assert!(after_legacy.ffi_calls > before_legacy.ffi_calls);
    assert_eq!(after_legacy.parameters, vec![(256, 0, 0.9)]);
    assert_eq!(after_legacy.observed_admission, vec![0]);
    assert!(processor.apply_prepared_automation(&events).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), after_legacy);
}

#[test]
fn fake_native_capacity_drops_overflow_without_corrupting_existing_points() {
    let mut processor = ffi::test_support::processor();
    for id in 0..256 {
        processor.add_parameter_change(id, 0, id as f64).unwrap();
    }
    let full = ffi::test_support::snapshot(&processor);
    assert_eq!(full.parameters.len(), 256);
    assert_eq!(full.dropped, 0);
    processor.add_parameter_change(256, 0, 1.0).unwrap();
    let overflow = ffi::test_support::snapshot(&processor);
    assert_eq!(overflow.parameters, full.parameters);
    assert_eq!(overflow.dropped, 1);
    assert_eq!(overflow.parameters[255], (255, 0, 255.0));
}

#[test]
fn malformed_subspan_preserves_fresh_admission_and_native_snapshot() {
    let events = plan_with_boundary(4);
    let mut processor = ffi::test_support::processor();
    processor.clear_parameter_changes();
    let before = ffi::test_support::snapshot(&processor);
    assert!(
        processor
            .apply_prepared_automation_subspan(&events, 0, 255)
            .is_err()
    );
    assert_eq!(ffi::test_support::snapshot(&processor), before);
    processor
        .apply_prepared_automation_subspan(&events, 0, 128)
        .unwrap();
    let after = ffi::test_support::snapshot(&processor);
    assert_eq!(after.admission, 2);
    assert_eq!(after.parameters.len(), 128);
    assert_eq!(after.parameters, events.points()[..128]);
    assert_eq!(after.observed_admission, vec![2; 128]);
}

#[test]
fn nonqueue_configuration_does_not_unlock_prepared_ownership() {
    let events = plan(4);
    let mut processor = ffi::test_support::processor();
    queue_prepared(&mut processor, &events);
    processor.set_editor_event_sink(std::ptr::null_mut(), None);
    assert!(processor.negotiate_bus_layout(&[], &[]).is_err());
    let before = ffi::test_support::snapshot(&processor);
    assert!(processor.add_parameter_change(8, 0, 0.5).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), before);
}

#[test]
fn overcapacity_preparation_rejection_preserves_fresh_admission_and_notes() {
    let mut processor = ffi::test_support::processor();
    processor.add_note_event(5, 60, 100, true).unwrap();
    processor.add_note_event(17, 60, 0, false).unwrap();
    processor.add_note_event(20, 64, 90, true).unwrap();
    processor.clear_parameter_changes();
    let before = ffi::test_support::snapshot(&processor);
    let segments = (0..257)
        .map(|id| AutomationSegment {
            parameter_id: id,
            start: 0,
            end: 1,
            from: 0.0,
            to: 0.5,
            curve: AutomationCurve::Power(2.0),
        })
        .collect::<Vec<_>>();
    assert!(prepare_automation(&segments).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), before);
    processor.apply_prepared_automation(&queue_256()).unwrap();
    let after = ffi::test_support::snapshot(&processor);
    assert_eq!(after.notes, before.notes);
    assert_eq!(after.parameters, queue_256().points());
    assert_eq!(after.dropped, 0);
}

#[test]
fn public_note_order_survives_clear_plan_and_rejected_mixed_write() {
    let events = plan(4);
    let mut processor = ffi::test_support::processor();
    processor.add_note_event(5, 60, 100, true).unwrap();
    processor.add_note_event(17, 60, 0, false).unwrap();
    processor.add_note_event(20, 64, 90, true).unwrap();
    let expected = vec![(5, 0x90, 60, 100), (17, 0x80, 60, 0), (20, 0x90, 64, 90)];
    assert_eq!(ffi::test_support::snapshot(&processor).notes, expected);
    processor.clear_parameter_changes();
    assert_eq!(ffi::test_support::snapshot(&processor).notes, expected);
    processor.apply_prepared_automation(&events).unwrap();
    let prepared = ffi::test_support::snapshot(&processor);
    assert!(processor.add_note_event(30, 67, 100, true).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), prepared);
    processor.clear_parameter_changes();
    assert_eq!(ffi::test_support::snapshot(&processor).notes, expected);
    processor.apply_prepared_automation(&queue_256()).unwrap();
    let full = ffi::test_support::snapshot(&processor);
    assert_eq!(full.notes, expected);
    assert_eq!(full.parameters.len(), 256);
    assert_eq!(full.dropped, 0);
}

#[test]
fn failed_processing_consumes_fake_packet_but_retains_prepared_owner_until_clear() {
    for buses in [false, true] {
        let events = plan(4);
        let mut processor = ffi::test_support::processor();
        queue_prepared(&mut processor, &events);
        ffi::test_support::fail_next_process(&mut processor, buses);
        if buses {
            let mut left = [0.0; 1];
            let mut right = [0.0; 1];
            let mut output = [Vst3OutputBus {
                channels: 2,
                left: &mut left,
                right: &mut right,
            }];
            assert!(processor.process_buses(&[], &mut output).is_err());
        } else {
            let input = [0.0; 1];
            let mut left = [0.0; 1];
            let mut right = [0.0; 1];
            assert!(
                processor
                    .process(&input, &input, &mut left, &mut right)
                    .is_err()
            );
        }
        let consumed = ffi::test_support::snapshot(&processor);
        assert!(consumed.parameters.is_empty());
        assert_eq!(consumed.admission, 2);
        assert!(processor.add_parameter_change(8, 0, 0.1).is_err());
        let after_reject = ffi::test_support::snapshot(&processor);
        assert_eq!(after_reject.parameters, consumed.parameters);
        assert_eq!(after_reject.admission, consumed.admission);
        processor.clear_parameter_changes();
        processor.apply_prepared_automation(&events).unwrap();
        assert_eq!(
            ffi::test_support::snapshot(&processor).parameters,
            events.points()
        );
    }
}

#[test]
fn failed_legacy_write_publishes_unknown_before_mutating_and_keeps_partial_storage() {
    let events = plan(4);
    let mut processor = ffi::test_support::processor();
    processor.clear_parameter_changes();
    ffi::test_support::fail_next_write(&mut processor);
    assert!(processor.set_parameter_normalized(8, 0.3).is_err());
    let dirty = ffi::test_support::snapshot(&processor);
    assert_eq!(dirty.admission, 0);
    assert_eq!(dirty.observed_admission, vec![0]);
    assert_eq!(dirty.parameters, vec![(8, -1, 0.3)]);
    assert!(processor.apply_prepared_automation(&events).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), dirty);
}

#[test]
fn editor_view_and_host_share_owner_lifetime_and_view_restore_is_guarded() {
    let mut processor = ffi::test_support::processor();
    let editor = processor.editor_host();
    let view = editor.create_view().unwrap();
    queue_prepared(&mut processor, &plan(4));
    let before = ffi::test_support::snapshot(&processor);
    assert!(view.restore_parameter_normalized(4, 0.9).is_err());
    assert_eq!(ffi::test_support::snapshot(&processor), before);
    assert_eq!(ffi::test_support::owner_count(&processor), 3);
    drop(view);
    drop(editor);
    assert_eq!(ffi::test_support::owner_count(&processor), 1);
}

#[test]
fn successful_process_and_process_buses_release_owner_for_legacy_followup() {
    for buses in [false, true] {
        let mut processor = ffi::test_support::processor();
        let events = plan(4);
        queue_prepared(&mut processor, &events);
        if buses {
            let mut left = [0.0; 1];
            let mut right = [0.0; 1];
            let mut output = [Vst3OutputBus {
                channels: 2,
                left: &mut left,
                right: &mut right,
            }];
            processor.process_buses(&[], &mut output).unwrap();
        } else {
            processor
                .process(&[0.0], &[0.0], &mut [0.0], &mut [0.0])
                .unwrap();
        }
        let processed = ffi::test_support::snapshot(&processor);
        assert_eq!(processed.admission, 0);
        assert!(processed.parameters.is_empty());
        processor.add_parameter_change(256, 0, 0.4).unwrap();
        let legacy = ffi::test_support::snapshot(&processor);
        assert!(legacy.ffi_calls > processed.ffi_calls);
        assert_eq!(legacy.parameters, vec![(256, 0, 0.4)]);
        processor.clear_parameter_changes();
        processor.apply_prepared_automation(&events).unwrap();
        assert_eq!(
            ffi::test_support::snapshot(&processor).parameters,
            events.points()
        );
    }
}
