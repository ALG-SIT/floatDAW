//! Offline reset must honor the receiver's negotiated MIDI capability.
use super::*;

#[test]
fn offline_reset_filters_only_generated_points_even_without_midi() {
    for mixed in [false, true] {
        let chain = SandboxGainChain::local_fallback(0);
        let point = SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.25,
        };
        let committed = SandboxParameterEvent {
            sample_offset: 3,
            value: 0.5,
            ..point
        };
        assert!(chain.push_automation_parameter_event(point));
        if mixed {
            assert!(chain.push_parameter_event(committed));
        }
        assert!(chain.push_automation_parameter_event(point));
        chain.reset_for_offline_render().unwrap();
        chain.reset_for_offline_render().unwrap();
        let input = [SandboxBusBuffer::new(0, 2, 128)];
        let output = [SandboxBusBuffer::new(0, 2, 128)];
        chain
            .process_bus_buffers_offline_block_checked(128, &input, &output)
            .unwrap();
        assert_eq!(
            chain.published_parameter_events_for_test(),
            mixed.then_some(committed).into_iter().collect::<Vec<_>>()
        );
        assert_eq!(
            f64::from_bits(chain.transport.gain_bits().load(Ordering::Acquire)),
            if mixed { 0.5 } else { 1.0 }
        );
    }
}

#[test]
fn audio_only_effect_offline_reset_does_not_stage_midi() {
    let chain = SandboxGainChain::local_fallback(0);
    assert!(!chain.accepts_midi());
    chain.reset_for_offline_render().unwrap();
    chain.queue_offline_all_sound_off().unwrap();
    assert!(
        chain.queued_midi_events_for_test().is_empty(),
        "audio-only effects must not receive instrument panic controllers"
    );
}

#[test]
fn offline_midi_cleanup_does_not_change_a_published_slot() {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    chain.reset_for_offline_render().unwrap();
    let expected = chain.queued_midi_events_for_test();
    let input = SandboxBusBuffer::new(0, 2, 128);
    let output = SandboxBusBuffer::new(0, 2, 128);
    chain
        .process_bus_buffers_offline_block_checked(128, &[input], &[output])
        .unwrap();
    let published = chain.input_submission_sequence_for_test();
    chain.transport.discard_staged_offline_midi(published);
    assert_eq!(chain.published_midi_events_for_test().1, expected);
}

#[test]
fn offline_reset_reports_when_its_release_packet_cannot_be_staged() {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    chain
        .transport
        .input_owner_store(1, protocol_v2::SlotOwner::Reading);
    assert!(matches!(
        chain.reset_for_offline_render(),
        Err(SandboxError::Unhealthy)
    ));
    chain
        .transport
        .input_owner_store(1, protocol_v2::SlotOwner::Empty);
    chain.reset_for_offline_render().unwrap();
    assert_eq!(chain.queued_midi_events_for_test().len(), 32);
}

#[test]
fn offline_cut_still_fails_when_midi_leaves_too_little_space() {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    let event = SandboxMidiEvent {
        sample_offset: 0,
        data: [0x80, 60, 0],
    };
    for _ in 0..(MAX_BLOCK_PARAM_EVENTS - 15) {
        assert!(chain.push_midi_event(event));
    }
    assert!(matches!(
        chain.queue_offline_all_sound_off(),
        Err(SandboxError::Unhealthy)
    ));
}

fn first_offline_packet_after_abort(
    cancel: Option<bool>,
    block_fallback_publication: bool,
) -> (Vec<SandboxMidiEvent>, Vec<SandboxParameterEvent>) {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    let cancelled = Arc::new(AtomicBool::new(false));
    chain.set_offline_cancellation(Some(Arc::clone(&cancelled)));
    let input = [SandboxBusBuffer::new(0, 2, 128)];
    let output = [SandboxBusBuffer::new(0, 2, 128)];
    let submit = || chain.process_bus_buffers_offline_block_checked(128, &input, &output);
    let _ = submit().unwrap();
    let previous = chain.input_submission_sequence_for_test();
    let block = previous as usize % SANDBOX_RING_BLOCKS;
    let parameter = SandboxParameterEvent {
        sample_offset: 7,
        parameter_id: 0,
        value: 0.5,
    };
    assert!(chain.push_parameter_event(parameter));
    if let Some(cancel) = cancel {
        // Model a still-owned ring slot after the unpublished input. On older
        // builds it prevents even the fallback publication, isolating the
        // stale-queue path from a fallback that publishes the aborted note.
        let following = (previous + 2) as usize % SANDBOX_RING_BLOCKS;
        if block_fallback_publication {
            chain
                .transport
                .input_generation(following)
                .store(previous + 2, Ordering::Release);
            chain
                .transport
                .input_owner_store(following, protocol_v2::SlotOwner::Reading);
        }
        assert!(
            chain.push_automation_parameter_event(SandboxParameterEvent {
                sample_offset: 23,
                value: 0.75,
                ..parameter
            })
        );
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 40,
            data: [0x90, 60, 100]
        }));
        if cancel {
            // No receipt yet. The render's cancellation interrupts the wait.
            chain
                .transport
                .output_sequence()
                .store(previous - 1, Ordering::Release);
            cancelled.store(true, Ordering::Release);
        } else {
            // The output cursor advanced, but the required receipt is invalid.
            chain
                .transport
                .output_owner_store(block, protocol_v2::SlotOwner::Empty);
        }
        assert!(submit().is_err());
        assert_eq!(chain.input_submission_sequence_for_test(), previous);
        assert_eq!(chain.queued_midi_events_for_test().len(), 1);
        if block_fallback_publication {
            chain
                .transport
                .input_generation(following)
                .store(0, Ordering::Release);
            chain
                .transport
                .input_owner_store(following, protocol_v2::SlotOwner::Empty);
        }
        chain
            .transport
            .output_owner_store(block, protocol_v2::SlotOwner::Ready);
        chain
            .transport
            .output_sequence()
            .store(previous, Ordering::Release);
        cancelled.store(false, Ordering::Release);
    }
    chain.reset_for_offline_render().unwrap();
    submit().unwrap();
    let params = chain.published_parameter_events_for_test();
    assert_eq!(params, [parameter]);
    (chain.published_midi_events_for_test().1, params)
}

#[test]
fn offline_retry_packet_after_failed_receipt_matches_uninterrupted() {
    assert_eq!(
        first_offline_packet_after_abort(Some(false), true),
        first_offline_packet_after_abort(None, false)
    );
}

#[test]
fn offline_retry_packet_after_cancelled_receipt_matches_uninterrupted() {
    assert_eq!(
        first_offline_packet_after_abort(Some(true), true),
        first_offline_packet_after_abort(None, false)
    );
}

#[test]
fn failed_offline_receipt_wait_does_not_publish_the_aborted_block() {
    for cancel in [false, true] {
        assert_eq!(
            first_offline_packet_after_abort(Some(cancel), false),
            first_offline_packet_after_abort(None, false)
        );
    }
}

#[test]
fn midi_receiver_offline_reset_preserves_panic_on_every_channel() {
    for is_instrument in [false, true] {
        let mut chain = SandboxGainChain::local_fallback(0);
        chain.accepts_midi = true;
        chain.is_instrument = is_instrument;
        chain.reset_for_offline_render().unwrap();
        let events = chain.queued_midi_events_for_test();
        assert_eq!(events.len(), 32);
        for channel in 0..16_u8 {
            for (offset, controller) in [64, 123].into_iter().enumerate() {
                assert_eq!(
                    events[usize::from(channel) * 2 + offset].data,
                    [0xb0 | channel, controller, 0]
                );
                assert_eq!(events[usize::from(channel) * 2 + offset].sample_offset, 0);
            }
        }
    }
}
