use super::*;

fn edge(edge: &str, length: i64, unit: &str) -> Command {
    let json = serde_json::json!({"kind":"trim_clip", "payload":{
        "clip":clip_id(20), "edge":edge, "new_length":{"type":unit,"value":length}
    }});
    let command: Command = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&command).unwrap(), json);
    command
}

fn apply(bus: &mut CommandBus, commands: Vec<Command>) {
    bus.apply_batch(
        Batch::new("edges", commands),
        user_context(
            1,
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
        ),
    )
    .unwrap();
}

fn midi_fixture() -> CommandBus {
    let mut clip = midi_clip(
        20,
        100,
        100,
        vec![midi_note(10, 40, 60, 90), midi_note(90, 20, 62, 85)],
    );
    let ClipContent::Midi(midi) = &mut clip.content else {
        unreachable!()
    };
    midi.local_start = BeatTick::new(10).unwrap();
    midi.events = [10, 30, 90]
        .map(|t| {
            MidiEvent::with_channel(
                BeatTick::new(t).unwrap(),
                MidiEventKind::ControlChange {
                    controller: 11,
                    value: 65,
                },
                3,
            )
        })
        .to_vec();
    let json = serde_json::to_string(&clip).unwrap();
    assert!(!json.contains("region_edit"));
    let original: Clip = serde_json::from_str(&json).unwrap();
    CommandBus::new(project(vec![midi_track(2, vec![original], "Piano")]))
}

fn current(bus: &CommandBus) -> &Clip {
    bus.project().clip(clip_id(20)).unwrap().1
}
fn midi(bus: &CommandBus) -> &MidiClipContent {
    let ClipContent::Midi(m) = &current(bus).content else {
        unreachable!()
    };
    m
}
fn events(bus: &CommandBus) -> Vec<i64> {
    midi(bus)
        .events
        .iter()
        .map(|e| {
            assert_eq!(e.channel, 3);
            e.at.get() - midi(bus).local_start.get()
        })
        .collect()
}
fn notes(bus: &CommandBus) -> Vec<(i64, i64)> {
    midi(bus)
        .notes
        .iter()
        .map(|n| (n.start.get() - midi(bus).local_start.get(), n.len.get()))
        .collect()
}
fn reload(bus: &CommandBus) -> CommandBus {
    let json = serde_json::to_string(current(bus)).unwrap();
    let saved: Clip = serde_json::from_str(&json).unwrap();
    saved.validate().unwrap();
    assert_eq!(&saved, current(bus));
    let track = if matches!(saved.content, ClipContent::Midi(_)) {
        midi_track(2, vec![saved], "Piano")
    } else {
        audio_track(2, vec![saved])
    };
    CommandBus::new(project(vec![track]))
}

#[test]
fn midi_edges_restore_notes_cc_and_allow_silence_on_both_sides() {
    let mut bus = midi_fixture();
    apply(
        &mut bus,
        vec![edge("start", 80, "musical"), edge("end", 60, "musical")],
    );
    assert_eq!(notes(&bus), [(0, 20)]);
    assert_eq!(events(&bus), [0]);
    let mut bus = reload(&bus);
    apply(
        &mut bus,
        vec![edge("end", 80, "musical"), edge("start", 100, "musical")],
    );
    assert_eq!(notes(&bus), [(0, 40), (80, 20)]);
    assert_eq!(events(&bus), [0, 20, 80]);
    apply(
        &mut bus,
        vec![edge("start", 150, "musical"), edge("end", 300, "musical")],
    );
    assert_eq!(
        current(&bus).placement,
        ClipPlacement::Musical {
            start: BeatTick::new(50).unwrap()
        }
    );
    assert_eq!(notes(&bus), [(50, 40), (130, 20)]);
    assert_eq!(events(&bus), [50, 70, 130]);
}

#[test]
fn repeat_keeps_period_after_reload_and_clips_partial_notes_and_cc() {
    let mut bus = midi_fixture();
    let initial = bus.project().clone();
    apply(&mut bus, vec![edge("loop_end", 220, "musical")]);
    assert_eq!(
        notes(&bus),
        [(0, 40), (80, 20), (100, 40), (180, 20), (200, 20)]
    );
    assert_eq!(events(&bus), [0, 20, 80, 100, 120, 180, 200]);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    bus.undo(&policy, false).unwrap();
    assert_eq!(&initial, bus.project());
    bus.redo(&policy, false).unwrap();
    let mut bus = reload(&bus);
    apply(
        &mut bus,
        vec![
            edge("loop_end", 305, "musical"),
            edge("end", 400, "musical"),
        ],
    );
    assert_eq!(events(&bus), [0, 20, 80, 100, 120, 180, 200, 220, 280, 300]);
    assert_eq!(notes(&bus).last(), Some(&(300, 5)));
    apply(&mut bus, vec![edge("start", 285, "musical")]);
    assert_eq!(notes(&bus)[0], (0, 25));
    assert_eq!(events(&bus)[0], 5);
}

#[test]
fn paste_reopens_hidden_midi_and_rejects_untrusted_or_stale_sources() {
    let mut bus = midi_fixture();
    apply(&mut bus, vec![edge("loop_end", 220, "musical")]);
    let expected = midi(&bus).clone();
    apply(&mut bus, vec![edge("end", 25, "musical")]);
    let revision = bus.revision().get();
    assert_eq!(notes(&bus), [(0, 25)]);
    assert_eq!(events(&bus), [0, 20]);
    let mut json = serde_json::json!({"kind":"duplicate_clip", "payload":{
        "source_clip_id":clip_id(20), "new_clip_id":clip_id(21), "target_track_id":track_id(2),
        "at":{"type":"musical", "start":400}, "clipboard":{"revision":revision}
    }});
    let paste: Command = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&paste).unwrap(), json);
    json["payload"]["clipboard"]["source"] = serde_json::to_value(current(&bus)).unwrap();
    assert!(serde_json::from_value::<Command>(json).is_err());
    apply(
        &mut bus,
        vec![Command::DeleteClip(DeleteClip { clip: clip_id(20) })],
    );
    let before = bus.project().clone();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    let agent = ApplyContext::execute(
        Actor::AI {
            session_id: "agent".into(),
        },
        Timestamp::new(1),
        policy.clone(),
    );
    let batch = Batch::new("paste", vec![paste.clone()]);
    assert_eq!(
        bus.apply_batch(batch, agent).unwrap_err(),
        CommandError::ExecuteNotAllowed
    );
    let mut stale = paste.clone();
    let Command::DuplicateClip(copy) = &mut stale else {
        unreachable!()
    };
    copy.clipboard.as_mut().unwrap().revision = revision + 100;
    let batch = Batch::new("stale", vec![paste.clone(), stale]);
    assert!(matches!(
        bus.apply_batch(batch, user_context(1, policy.clone())),
        Err(CommandError::StaleDraft { .. })
    ));
    assert_eq!(bus.project(), &before);
    let reveal = Command::TrimClip(TrimClip {
        clip: clip_id(21),
        edge: Edge::End,
        new_length: DurationValue::Musical(BeatTick::new(220).unwrap()),
    });
    apply(&mut bus, vec![paste, reveal]);
    assert_eq!(
        bus.project().clip(clip_id(21)).unwrap().1.content,
        ClipContent::Midi(expected)
    );
    bus.undo(&policy, false).unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn midi_add_inside_trim_does_not_retrigger_sustained_note() {
    let held = midi_note(0, 40, 60, 90);
    let added = midi_note(5, 5, 64, 80);
    let clip = midi_clip(20, 100, 100, vec![held]);
    let mut bus = CommandBus::new(project(vec![midi_track(2, vec![clip], "Piano")]));
    apply(
        &mut bus,
        vec![
            edge("end", 20, "musical"),
            Command::AddNotes(AddNotes {
                clip: clip_id(20),
                notes: vec![added],
            }),
            edge("end", 100, "musical"),
        ],
    );
    assert_eq!(midi(&bus).notes, [held, added]);
}

#[test]
fn midi_trim_matches_duplicate_notes_before_assigning_velocity_edits() {
    let held = midi_note(0, 40, 60, 90);
    let other = midi_note(0, 60, 60, 70);
    let removed = midi_note(5, 5, 64, 80);
    let clip = midi_clip(20, 100, 100, vec![held, held, other, removed]);
    let mut bus = CommandBus::new(project(vec![midi_track(2, vec![clip], "Piano")]));
    apply(
        &mut bus,
        vec![
            edge("end", 20, "musical"),
            Command::DeleteNotes(DeleteNotes {
                clip: clip_id(20),
                notes: vec![removed],
            }),
            Command::SetNoteVelocity(SetNoteVelocity {
                clip: clip_id(20),
                from: vec![midi_note(0, 20, 60, 70)],
                velocity: 110,
            }),
        ],
    );
    let mut bus = reload(&bus);
    apply(&mut bus, vec![edge("end", 100, "musical")]);
    assert_eq!(midi(&bus).notes, [held, held, midi_note(0, 60, 60, 110)]);
}

#[test]
fn midi_repeat_recovers_hidden_copies_after_individual_velocity_edit() {
    for (right, left) in [(150, 0), (125, 115)] {
        let mut bus = midi_fixture();
        apply(&mut bus, vec![edge("loop_end", 300, "musical")]);
        apply(&mut bus, vec![edge("end", right, "musical")]);
        if left != 0 {
            apply(&mut bus, vec![edge("start", right - left, "musical")]);
            assert_eq!(notes(&bus), [(0, 10)]);
        }
        let edited = *midi(&bus).notes.last().unwrap();
        apply(
            &mut bus,
            vec![Command::SetNoteVelocity(SetNoteVelocity {
                clip: clip_id(20),
                from: vec![edited],
                velocity: 55,
            })],
        );
        let before = bus.project().clone();
        assert!(matches!(
            bus.apply_batch(
                Batch::new("over budget", vec![edge("loop_end", 20_000_100, "musical")]),
                user_context(1, permissive_policy(8)),
            ),
            Err(CommandError::TrimOutOfBounds)
        ));
        assert_eq!(&before, bus.project());
        let mut bus = reload(&bus);
        apply(&mut bus, vec![edge("end", 300 - left, "musical")]);
        if left != 0 {
            apply(&mut bus, vec![edge("start", 300, "musical")]);
        }
        assert_eq!(
            notes(&bus),
            [
                (0, 40),
                (80, 20),
                (100, 40),
                (180, 20),
                (200, 40),
                (280, 20)
            ]
        );
        assert_eq!(events(&bus), [0, 20, 80, 100, 120, 180, 200, 220, 280]);
        assert_eq!(
            midi(&bus)
                .notes
                .iter()
                .map(|n| n.velocity)
                .collect::<Vec<_>>(),
            [90, 85, 55, 85, 90, 85]
        );
    }
}

#[test]
fn audio_restores_source_and_repeats_only_the_selected_window() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, vec![audio_clip(20, 50, 100)])]));
    apply(
        &mut bus,
        vec![edge("start", 80, "samples"), edge("end", 55, "samples")],
    );
    let mut bus = reload(&bus);
    apply(
        &mut bus,
        vec![edge("start", 75, "samples"), edge("end", 100, "samples")],
    );
    assert_eq!(current(&bus).content, audio_clip(20, 50, 100).content);
    apply(
        &mut bus,
        vec![
            edge("start", 80, "samples"),
            edge("end", 55, "samples"),
            edge("loop_end", 130, "samples"),
        ],
    );
    let ClipContent::Audio(audio) = &current(&bus).content else {
        unreachable!()
    };
    assert!(audio.looped);
    assert_eq!(audio.source_start.get(), 20);
    assert_eq!(audio.source_len, 55);
    assert_eq!(current(&bus).extent, ClipExtent::Samples { len: 130 });
}

#[test]
fn legacy_loop_start_edit_preserves_phase_and_source_length() {
    let mut clip = audio_clip(20, 0, 4);
    clip.extent = ClipExtent::Samples { len: 12 };
    let ClipContent::Audio(audio) = &mut clip.content else {
        unreachable!()
    };
    audio.looped = true;
    let mut bus = CommandBus::new(project(vec![audio_track(2, vec![clip])]));
    apply(&mut bus, vec![edge("start", 9, "samples")]);
    let window = current(&bus).region_window().unwrap();
    assert_eq!((window.period, window.offset), (Some(4), 3));
    apply(
        &mut bus,
        vec![edge("start", 12, "samples"), edge("end", 17, "samples")],
    );
    assert_eq!(current(&bus).extent, ClipExtent::Samples { len: 17 });
}

#[test]
fn reject_unbounded_repeat_and_source_overrun_atomically() {
    for (mut bus, commands) in [
        (midi_fixture(), vec![edge("loop_end", i64::MAX, "musical")]),
        (midi_fixture(), vec![edge("start", 201, "musical")]),
        (midi_fixture(), vec![edge("loop_end", 0, "musical")]),
        (
            CommandBus::new(project(vec![audio_track(2, vec![audio_clip(20, 50, 100)])])),
            vec![edge("end", 70, "samples"), edge("end", 101, "samples")],
        ),
    ] {
        let before = bus.project().clone();
        assert!(
            bus.apply_batch(
                Batch::new("invalid", commands),
                user_context(1, permissive_policy(8))
            )
            .is_err()
        );
        assert_eq!(&before, bus.project())
    }
}
