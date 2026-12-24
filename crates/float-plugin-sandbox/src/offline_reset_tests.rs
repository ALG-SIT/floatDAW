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
