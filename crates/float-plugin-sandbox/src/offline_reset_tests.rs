//! Offline reset must honor the receiver's negotiated MIDI capability.
use super::*;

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
fn retry_keeps_non_preparation_midi_and_parameter_events() {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    let release = SandboxMidiEvent {
        sample_offset: 9,
        data: [0x80, 60, 0],
    };
    let pedal = SandboxMidiEvent {
        sample_offset: 5,
        data: [0xb0, 64, 0],
    };
    assert!(chain.push_midi_event(release));
    chain.reset_for_offline_render().unwrap();
    let preparation = chain.queued_midi_events_for_test()[1..].to_vec();
    assert_eq!(preparation.len(), 32);
    chain.queue_offline_all_sound_off().unwrap();
    // Same MIDI bytes as a preparation event, but from the regular MIDI API.
    assert!(chain.push_midi_event(pedal));
    let parameter = SandboxParameterEvent {
        sample_offset: 7,
        parameter_id: 0,
        value: 0.5,
    };
    assert!(chain.push_parameter_event(parameter));

    chain.reset_for_offline_render().unwrap();
    let expected = [release, pedal]
        .into_iter()
        .chain(preparation)
        .collect::<Vec<_>>();
    assert_eq!(chain.queued_midi_events_for_test(), expected);
    let input = SandboxBusBuffer::new(0, 2, 128);
    let output = SandboxBusBuffer::new(0, 2, 128);
    chain
        .process_bus_buffers_offline_block_checked(128, &[input], &[output])
        .unwrap();
    assert_eq!(chain.published_midi_events_for_test().1, expected);
    assert_eq!(chain.published_parameter_events_for_test(), vec![parameter]);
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
fn offline_reset_still_fails_when_regular_midi_leaves_too_little_space() {
    let mut chain = SandboxGainChain::local_fallback(0);
    chain.accepts_midi = true;
    let event = SandboxMidiEvent {
        sample_offset: 0,
        data: [0x80, 60, 0],
    };
    for _ in 0..(MAX_BLOCK_PARAM_EVENTS - 31) {
        assert!(chain.push_midi_event(event));
    }
    assert!(matches!(
        chain.reset_for_offline_render(),
        Err(SandboxError::Unhealthy)
    ));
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
