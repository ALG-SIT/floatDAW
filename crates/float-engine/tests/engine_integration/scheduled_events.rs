//! Scheduled-event to callback-local offset acceptance tests.

use float_core::TrackId;
use float_engine::{RtEvent, RtTrackParameter, ScheduledEvent, scheduled_events_for_block};
use uuid::Uuid;

fn event(sample: u64, value: f64) -> ScheduledEvent {
    ScheduledEvent {
        absolute_sample: sample,
        event: RtEvent::SetParam {
            track: TrackId::from_uuid(Uuid::nil()),
            parameter: RtTrackParameter::GainDb,
            value,
            write: None,
        },
    }
}

#[test]
fn scheduled_events_cross_block_boundaries_with_exact_offsets() {
    let events = [
        event(127, 1.0),
        event(128, 2.0),
        event(255, 3.0),
        event(256, 4.0),
    ];
    let first = scheduled_events_for_block(0, 128, &events);
    let second = scheduled_events_for_block(128, 128, &events);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].sample_offset, 127);
    assert_eq!(
        second
            .iter()
            .map(|event| event.sample_offset)
            .collect::<Vec<_>>(),
        vec![0, 127]
    );
}

#[test]
fn same_sample_events_keep_service_order() {
    let events = [event(130, 1.0), event(130, 2.0)];
    let block = scheduled_events_for_block(128, 128, &events);
    assert_eq!(block.len(), 2);
    assert_eq!(block[0].sample_offset, 2);
    assert_eq!(block[1].sample_offset, 2);
}
