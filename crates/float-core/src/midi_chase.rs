//! Allocation-free MIDI controller initialization shared by playback and export.

use crate::MidiEventKind;

/// A positioned controller event viewed by the playback chase algorithm.
///
/// The position type is deliberately generic: playback uses samples while MIDI
/// export can use the same sample positions without converting through beats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiChaseEvent<P> {
    /// Timeline position compared with the requested playback start.
    pub position: P,
    /// Zero-based MIDI channel.
    pub channel: u8,
    /// Controller payload.
    pub kind: MidiEventKind,
    /// Whether the source clip is currently muted.
    pub muted: bool,
}

/// Dispatches pitch-bend sensitivity RPN messages on channel zero and every used channel.
///
/// Channels are clamped to the MIDI range and visited in ascending order. Only
/// fixed-size arrays and the supplied iterators are used, so this function is
/// suitable for the real-time callback.
pub fn for_each_midi_pitch_bend_rpn(
    channels: impl IntoIterator<Item = u8>,
    semitones: u8,
    mut dispatch: impl FnMut(u8, MidiEventKind),
) {
    let mut active_channels = [false; 16];
    active_channels[0] = true;
    for channel in channels {
        active_channels[usize::from(channel.min(15))] = true;
    }
    dispatch_pitch_bend_rpn(&active_channels, semitones, &mut dispatch);
}

/// Dispatches controller resets and the latest unmuted values before `start`.
///
/// Controller numbers retain their first-appearance order from `events`.
/// Reset even controllers found only in muted clips: a previous pass may
/// have played them before mute. These are song defaults, not CC121 (ADR-0136).
/// Channel zero is always initialized. This function performs no allocation,
/// locking, I/O, or waiting and can therefore run on the real-time callback.
pub fn for_each_midi_controller_chase<P: Copy + PartialOrd>(
    events: impl Iterator<Item = MidiChaseEvent<P>> + Clone,
    start: P,
    mut dispatch: impl FnMut(u8, MidiEventKind),
) {
    let mut active_channels = [false; 16];
    active_channels[0] = true;
    for event in events.clone() {
        active_channels[usize::from(event.channel.min(15))] = true;
    }
    for channel in 0..16_u8 {
        if !active_channels[usize::from(channel)] {
            continue;
        }
        dispatch(channel, MidiEventKind::PitchBend { value: 8_192 });
        let mut pitch = None;
        let mut pressure = None;
        let mut program = None;
        for event in events.clone().filter(|event| {
            event.channel.min(15) == channel && event.position < start && !event.muted
        }) {
            match event.kind {
                MidiEventKind::PitchBend { .. } => pitch = Some(event.kind),
                MidiEventKind::ChannelPressure { .. } => pressure = Some(event.kind),
                MidiEventKind::ProgramChange { .. } => program = Some(event.kind),
                MidiEventKind::ControlChange { .. } => {}
            }
        }
        if let Some(kind) = pitch {
            dispatch(channel, kind);
        }
        dispatch(channel, MidiEventKind::ChannelPressure { value: 0 });
        if let Some(kind) = pressure {
            dispatch(channel, kind);
        }
        if let Some(kind) = program {
            dispatch(channel, kind);
        }
        for (index, event) in events.clone().enumerate() {
            let MidiEventKind::ControlChange { controller, .. } = event.kind else {
                continue;
            };
            if event.channel.min(15) != channel
                || events.clone().take(index).any(|previous| {
                    previous.channel.min(15) == channel
                        && matches!(previous.kind,
                        MidiEventKind::ControlChange { controller: previous_controller, .. }
                            if previous_controller == controller)
                })
            {
                continue;
            }
            dispatch(
                channel,
                MidiEventKind::ControlChange {
                    controller,
                    value: match controller {
                        7 => 100,     // Channel volume
                        8 | 10 => 64, // Balance and pan
                        11 => 127,    // Expression
                        _ => 0,
                    },
                },
            );
            let latest = events
                .clone()
                .filter(|candidate| {
                    candidate.channel.min(15) == channel
                        && candidate.position < start
                        && !candidate.muted
                        && matches!(candidate.kind,
                        MidiEventKind::ControlChange { controller: candidate_controller, .. }
                            if candidate_controller == controller)
                })
                .last()
                .map(|candidate| candidate.kind);
            if let Some(kind) = latest {
                dispatch(channel, kind);
            }
        }
    }
}

/// Dispatches the complete controller initialization used when playback starts.
///
/// Pitch-bend sensitivity comes first, followed by center bend on channels that
/// have notes but no events, then the ordinary reset and chase sequence. The
/// implementation uses fixed-size channel arrays and no heap allocation.
pub fn for_each_midi_track_chase<P: Copy + PartialOrd>(
    note_channels: impl IntoIterator<Item = u8>,
    events: impl Iterator<Item = MidiChaseEvent<P>> + Clone,
    start: P,
    semitones: u8,
    mut dispatch: impl FnMut(u8, MidiEventKind),
) {
    let mut channels = [false; 16];
    let mut event_channels = [false; 16];
    channels[0] = true;
    for channel in note_channels {
        channels[usize::from(channel.min(15))] = true;
    }
    for event in events.clone() {
        let channel = usize::from(event.channel.min(15));
        channels[channel] = true;
        event_channels[channel] = true;
    }
    dispatch_pitch_bend_rpn(&channels, semitones, &mut dispatch);
    for (channel, active) in channels.into_iter().enumerate().skip(1) {
        if active && !event_channels[channel] {
            dispatch(channel as u8, MidiEventKind::PitchBend { value: 8_192 });
        }
    }
    for_each_midi_controller_chase(events, start, dispatch);
}

fn dispatch_pitch_bend_rpn(
    channels: &[bool; 16],
    semitones: u8,
    dispatch: &mut impl FnMut(u8, MidiEventKind),
) {
    for (channel, active) in channels.iter().enumerate() {
        if *active {
            for (controller, value) in crate::pitch_bend_range_rpn(semitones) {
                dispatch(
                    channel as u8,
                    MidiEventKind::ControlChange { controller, value },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(controller: u8, value: u8) -> MidiEventKind {
        MidiEventKind::ControlChange { controller, value }
    }

    #[test]
    fn full_chase_keeps_rpn_order_and_initializes_note_only_channels() {
        let events = [
            MidiChaseEvent {
                position: 2,
                channel: 5,
                kind: cc(64, 127),
                muted: false,
            },
            MidiChaseEvent {
                position: 9,
                channel: 5,
                kind: cc(7, 23),
                muted: false,
            },
        ];
        let mut actual = Vec::new();
        for_each_midi_track_chase([5, 6], events.into_iter(), 4, 12, |channel, kind| {
            actual.push((channel, kind))
        });

        let mut expected = Vec::new();
        for channel in [0, 5, 6] {
            expected.extend(
                crate::pitch_bend_range_rpn(12)
                    .map(|(controller, value)| (channel, cc(controller, value))),
            );
        }
        expected.push((6, MidiEventKind::PitchBend { value: 8_192 }));
        expected.extend([
            (0, MidiEventKind::PitchBend { value: 8_192 }),
            (0, MidiEventKind::ChannelPressure { value: 0 }),
            (5, MidiEventKind::PitchBend { value: 8_192 }),
            (5, MidiEventKind::ChannelPressure { value: 0 }),
            (5, cc(64, 0)),
            (5, cc(64, 127)),
            (5, cc(7, 100)),
        ]);
        assert_eq!(actual, expected);
    }

    #[test]
    fn muted_clip_resets_previous_pass_without_chasing_its_value() {
        let event = MidiChaseEvent {
            position: 2,
            channel: 0,
            kind: cc(7, 23),
            muted: false,
        };
        let mut volume = None;
        for (muted, expected) in [(false, 23), (true, 100)] {
            let events = [MidiChaseEvent { muted, ..event }];
            for_each_midi_controller_chase(events.into_iter(), 3, |_, kind| {
                if let MidiEventKind::ControlChange {
                    controller: 7,
                    value,
                } = kind
                {
                    volume = Some(value);
                }
            });
            assert_eq!(volume, Some(expected));
        }
    }

    #[test]
    fn chase_preserves_first_appearance_order_instead_of_controller_number_order() {
        let events = [101, 100, 6].map(|controller| MidiChaseEvent {
            position: 2,
            channel: 0,
            kind: cc(controller, 12),
            muted: false,
        });
        let mut actual = Vec::new();
        for_each_midi_controller_chase(events.into_iter(), 4, |_, kind| {
            actual.push(kind);
        });
        assert_eq!(
            actual,
            [
                MidiEventKind::PitchBend { value: 8_192 },
                MidiEventKind::ChannelPressure { value: 0 },
                cc(101, 0),
                cc(101, 12),
                cc(100, 0),
                cc(100, 12),
                cc(6, 0),
                cc(6, 12),
            ]
        );
    }
}
