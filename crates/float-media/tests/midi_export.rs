//! Integration tests for MIDI arrangement export and atomic publication.

use float_core::{
    BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db, EffectInstance,
    InstanceId, LoopRegion, MeterMap, MeterSegment, MidiClipContent, MidiEvent, MidiEventKind,
    MixerState, Note, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta,
    ProjectRevision, TICKS_PER_QUARTER, TempoMap, TimeSignature, Track, TrackId, TrackKind,
    TrackMixState,
};
use float_media::{MidiExportArgs, MidiExportError, MidiExportRangeKind, MidiFile, export_midi};
use uuid::Uuid;

fn beat(quarters: i64) -> BeatTick {
    BeatTick::new(quarters * TICKS_PER_QUARTER).unwrap()
}

fn track(n: u128, channel: u8, muted: bool, clip_muted: bool, drums: bool) -> Track {
    let mut clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(1000 + n)),
        ClipPlacement::Musical { start: beat(0) },
        ClipExtent::Musical { len: beat(4) },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::with_channel(beat(0), beat(4), 60, 90, channel)],
            events: vec![MidiEvent::with_channel(
                beat(2),
                MidiEventKind::ProgramChange { program: 5 },
                channel,
            )],
            local_start: beat(0),
            local_len: beat(4),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    clip.muted = clip_muted;
    let chain = if drums {
        vec![EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(2000 + n)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.drums".into(),
            },
            "drums",
            0,
        )]
    } else {
        Vec::new()
    };
    Track::from_parts(
        TrackId::from_uuid(Uuid::from_u128(n)),
        TrackKind::Midi,
        format!("Part {n}"),
        vec![clip],
        chain,
        Vec::new(),
        TrackMixState {
            mute: muted,
            solo: n == 1,
            ..Default::default()
        },
    )
}

fn fixture(tracks: Vec<Track>) -> Project {
    let tempo = TempoMap::constant(48_000, 120.0)
        .unwrap()
        .add_change(
            float_core::TempoChangeId::from_uuid(Uuid::from_u128(1234)),
            beat(1),
            60.0,
        )
        .unwrap();
    let meter = MeterMap::new(vec![
        MeterSegment::new(beat(0), TimeSignature::new(4, 4).unwrap()).unwrap(),
        MeterSegment::new(beat(1), TimeSignature::new(3, 8).unwrap()).unwrap(),
    ])
    .unwrap();
    let cycle = LoopRegion::new(
        true,
        tempo.beat_to_sample(beat(2)).get() as u64,
        tempo.beat_to_sample(beat(3)).get() as u64,
    )
    .unwrap();
    Project::with_project_state(
        ProjectMeta::with_meter_map(
            1,
            ProjectId::from_uuid(Uuid::from_u128(9000)),
            48_000,
            tempo,
            meter,
        )
        .unwrap(),
        tracks,
        MixerState::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        cycle,
    )
    .unwrap()
}

fn args(out: &std::path::Path) -> MidiExportArgs {
    MidiExportArgs {
        output_path: out.into(),
        track_ids: None,
        include_muted: false,
        range_kind: MidiExportRangeKind::All,
    }
}

fn with_clips(source: &Track, clips: Vec<Clip>) -> Track {
    Track::from_parts(
        source.id(),
        TrackKind::Midi,
        source.name(),
        clips,
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    )
}

#[test]
fn bend_range_rpn_for_full_export() {
    assert_bend_range_rpn(MidiExportRangeKind::All);
}

#[test]
fn bend_range_rpn_for_loop_export() {
    assert_bend_range_rpn(MidiExportRangeKind::Loop);
}

fn assert_bend_range_rpn(range: MidiExportRangeKind) {
    let seed = track(1, 0, false, false, false);
    let mut clip = seed.clips()[0].clone();
    let ClipContent::Midi(midi) = &mut clip.content else {
        unreachable!()
    };
    midi.notes
        .push(Note::with_channel(beat(2), beat(1), 62, 90, 4));
    let project = fixture(vec![
        with_clips(&seed, vec![clip])
            .with_pitch_bend_range(12)
            .unwrap(),
        track(2, 0, false, false, false),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("bend.mid"));
    args.range_kind = range;
    let result = export_midi(&project, "Song", ProjectRevision::ZERO, &args, true).unwrap();
    let parsed = MidiFile::read(&result.path).unwrap();
    let cc = |part: usize| {
        parsed.tracks[part]
            .events
            .iter()
            .filter_map(|event| {
                let MidiEventKind::ControlChange { controller, value } = event.kind else {
                    return None;
                };
                Some((event.tick, event.channel, controller, value))
            })
            .collect::<Vec<_>>()
    };
    let expected: Vec<_> = [0, 4]
        .into_iter()
        .flat_map(|channel| {
            [(101, 0), (100, 0), (6, 12), (38, 0), (101, 127), (100, 127)]
                .map(move |(cc, value)| (0, channel, cc, value))
        })
        .collect();
    assert_eq!(cc(1), expected, "{range:?}");
    let expected_default: Vec<_> = [(101, 0), (100, 0), (6, 2), (38, 0), (101, 127), (100, 127)]
        .map(|(cc, value)| (0, 0, cc, value))
        .into_iter()
        .collect();
    assert_eq!(cc(2), expected_default, "{range:?}");
}

#[test]
fn region_edges_export_partial_repeats_with_cc_at_the_same_ticks() {
    use float_core::{
        Actor, ApplyContext, Batch, Command, CommandBus, CommandPolicy, DurationValue, Edge,
        PermissionLevel, Timestamp, TrimClip,
    };
    let source = track(1, 0, false, false, false);
    let mut clip = source.clips()[0].clone();
    let ClipContent::Midi(midi) = &mut clip.content else {
        unreachable!()
    };
    midi.events[0].kind = MidiEventKind::ControlChange {
        controller: 11,
        value: 70,
    };
    let command = Command::TrimClip(TrimClip {
        clip: clip.id,
        edge: Edge::LoopEnd,
        new_length: DurationValue::Musical(beat(9)),
    });
    let mut bus = CommandBus::new(fixture(vec![with_clips(&source, vec![clip])]));
    bus.apply_batch(
        Batch::new("repeat", vec![command]),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        ),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let result = export_midi(
        bus.project(),
        "Region",
        ProjectRevision::new(1),
        &args(&dir.path().join("region.mid")),
        true,
    )
    .unwrap();
    let parsed = MidiFile::read(&result.path).unwrap();
    let part = &parsed.tracks[1];
    assert_eq!(
        part.notes
            .iter()
            .map(|n| (n.tick, n.len))
            .collect::<Vec<_>>(),
        [(0, 3840), (3840, 3840), (7680, 960)]
    );
    assert_eq!(
        part.events
            .iter()
            .filter(|e| matches!(
                e.kind,
                MidiEventKind::ControlChange {
                    controller: 11,
                    value: 70
                }
            ))
            .map(|e| e.tick)
            .collect::<Vec<_>>(),
        [1920, 5760]
    );
}

#[test]
fn loop_clips_notes_and_carries_tempo_and_meter() {
    let project = fixture(vec![track(1, 0, false, false, false)]);
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("loop.mid"));
    args.range_kind = MidiExportRangeKind::Loop;
    let result = export_midi(&project, "Song", ProjectRevision::new(42), &args, false).unwrap();
    let parsed = MidiFile::read(&result.path).unwrap();
    let note = parsed.tracks[1].notes[0];
    assert_eq!((note.tick, note.len, parsed.end_tick), (0, 960, 960));
    assert_eq!(
        parsed
            .tempo_changes
            .iter()
            .map(|x| (x.tick, x.bpm))
            .collect::<Vec<_>>(),
        [(0, 60.0)]
    );
    assert_eq!(
        parsed
            .meter_changes
            .iter()
            .map(|x| (x.tick, x.numerator, x.denominator))
            .collect::<Vec<_>>(),
        [(0, 3, 8)]
    );
    assert_eq!(parsed.tracks[1].events[0].tick, 0);
    assert_eq!(
        (result.range.start_tick, result.range.end_tick),
        (beat(2), beat(3))
    );
    assert_eq!(result.revision, 42);
}

#[test]
fn loop_chases_cc() {
    assert_loop_chase(
        MidiEventKind::ControlChange {
            controller: 64,
            value: 127,
        },
        MidiEventKind::ControlChange {
            controller: 64,
            value: 0,
        },
    );
}

#[test]
fn loop_chases_program() {
    assert_loop_chase(
        MidiEventKind::ProgramChange { program: 27 },
        MidiEventKind::ProgramChange { program: 11 },
    );
}

#[test]
fn loop_chases_bend() {
    assert_loop_chase(
        MidiEventKind::PitchBend { value: 9_321 },
        MidiEventKind::PitchBend { value: 8_192 },
    );
}

#[test]
fn loop_chases_pressure() {
    assert_loop_chase(
        MidiEventKind::ChannelPressure { value: 65 },
        MidiEventKind::ChannelPressure { value: 23 },
    );
}

fn assert_loop_chase(latest: MidiEventKind, older: MidiEventKind) {
    let seed = track(1, 0, false, false, false);
    let make_clip = |id, start, event, muted| {
        let mut clip = Clip::new(
            ClipId::from_uuid(Uuid::from_u128(id)),
            ClipPlacement::Musical { start: beat(start) },
            ClipExtent::Musical { len: beat(4) },
            ClipContent::Midi(MidiClipContent {
                notes: vec![Note::with_channel(beat(0), beat(1), 60, 90, 3)],
                events: event,
                local_start: beat(0),
                local_len: beat(4),
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        clip.muted = muted;
        clip
    };
    let tracks = vec![with_clips(
        &seed,
        vec![
            make_clip(
                101,
                0,
                vec![
                    MidiEvent::with_channel(beat(2), latest, 3),
                    MidiEvent::with_channel(beat(1), older, 3),
                    MidiEvent::with_channel(beat(1), older, 7),
                ],
                false,
            ),
            make_clip(
                102,
                4,
                vec![MidiEvent::with_channel(beat(1), older, 3)],
                true,
            ),
            make_clip(
                103,
                16,
                vec![MidiEvent::with_channel(beat(0), older, 3)],
                false,
            ),
        ],
    )];
    let tempo = TempoMap::constant(48_000, 120.0).unwrap();
    let sample = |quarters| tempo.beat_to_sample(beat(quarters)).get() as u64;
    let cycle = LoopRegion::new(true, sample(16), sample(32)).unwrap();
    let project = Project::with_project_state(
        ProjectMeta::with_meter_map(
            1,
            ProjectId::from_uuid(Uuid::from_u128(9000)),
            48_000,
            tempo,
            MeterMap::constant(TimeSignature::new(4, 4).unwrap()).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        cycle,
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("chase.mid"));
    args.range_kind = MidiExportRangeKind::Loop;
    for include_muted in [false, true] {
        args.include_muted = include_muted;
        let result = export_midi(&project, "Song", ProjectRevision::ZERO, &args, true).unwrap();
        let file = MidiFile::read(&result.path).unwrap();
        let chased = if include_muted { older } else { latest };
        let mut expected = Vec::new();
        for channel in [0, 3, 7] {
            expected.extend(
                float_core::pitch_bend_range_rpn(2).map(|(controller, value)| {
                    (
                        0,
                        channel,
                        MidiEventKind::ControlChange { controller, value },
                    )
                }),
            );
        }
        expected.extend([
            (0, 0, MidiEventKind::PitchBend { value: 8_192 }),
            (0, 0, MidiEventKind::ChannelPressure { value: 0 }),
        ]);
        for (channel, kind) in [(3, chased), (7, older)] {
            expected.push((0, channel, MidiEventKind::PitchBend { value: 8_192 }));
            if matches!(kind, MidiEventKind::PitchBend { .. }) {
                expected.push((0, channel, kind));
            }
            expected.push((0, channel, MidiEventKind::ChannelPressure { value: 0 }));
            if matches!(kind, MidiEventKind::ChannelPressure { .. })
                || matches!(kind, MidiEventKind::ProgramChange { .. })
            {
                expected.push((0, channel, kind));
            }
            if let MidiEventKind::ControlChange { controller, .. } = kind {
                expected.push((
                    0,
                    channel,
                    MidiEventKind::ControlChange {
                        controller,
                        value: 0,
                    },
                ));
                expected.push((0, channel, kind));
            }
        }
        // An event at the loop start runs after all chased channels.
        expected.push((0, 3, older));
        assert_eq!(
            file.tracks[1]
                .events
                .iter()
                .map(|event| (event.tick, event.channel, event.kind))
                .collect::<Vec<_>>(),
            expected,
            "include_muted={include_muted}"
        );
    }
}

#[test]
fn invalid_tracks_and_empty_results_do_not_create_files() {
    let audio = Track::new(
        TrackId::from_uuid(Uuid::from_u128(2)),
        TrackKind::Audio,
        "Audio",
    );
    let project = fixture(vec![track(1, 0, true, false, false), audio]);
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("check.mid"));
    for bad in [2, 77] {
        args.track_ids = Some(vec![
            project.tracks()[0].id(),
            TrackId::from_uuid(Uuid::from_u128(bad)),
        ]);
        assert!(matches!(
            export_midi(&project, "Song", ProjectRevision::new(0), &args, false),
            Err(MidiExportError::InvalidTrackIds)
        ));
    }
    args.track_ids = None;
    assert!(matches!(
        export_midi(&project, "Song", ProjectRevision::new(0), &args, false),
        Err(MidiExportError::NothingToExport)
    ));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn exported_midi_uses_normal_unix_file_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let project = fixture(vec![track(1, 0, false, false, false)]);
    let dir = tempfile::tempdir().unwrap();
    let ordinary = std::fs::File::create(dir.path().join("ordinary")).unwrap();
    let expected = ordinary.metadata().unwrap().permissions().mode() & 0o777;
    for (name, overwrite) in [("new.mid", false), ("replace.mid", true)] {
        let args = args(&dir.path().join(name));
        export_midi(&project, "Song", ProjectRevision::ZERO, &args, overwrite).unwrap();
        let actual = std::fs::metadata(&args.output_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            actual, expected,
            "mode {actual:o} instead of {expected:o} for {name}"
        );
    }
}

#[test]
fn no_clobber_preserves_bytes_and_cleans_staging() {
    let project = fixture(vec![track(1, 0, false, false, false)]);
    let dir = tempfile::tempdir().unwrap();
    let args = args(&dir.path().join("existing.mid"));
    std::fs::write(&args.output_path, b"existing contents").unwrap();
    assert!(matches!(
        export_midi(&project, "Song", ProjectRevision::new(0), &args, false),
        Err(MidiExportError::OutputExists)
    ));
    assert_eq!(
        std::fs::read(&args.output_path).unwrap(),
        b"existing contents"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    let result = export_midi(&project, "Song", ProjectRevision::new(0), &args, true).unwrap();
    let bytes = std::fs::read(&args.output_path).unwrap();
    assert_eq!(result.bytes, bytes.len());
    assert_eq!(result.blake3, blake3::hash(&bytes).to_hex().as_str());
}

#[cfg(windows)]
#[test]
fn windows_long_path_midi_publish_and_overwrite() {
    use std::os::windows::ffi::OsStrExt;

    let project = fixture(vec![track(1, 0, false, false, false)]);
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("書出".repeat(118));
    std::fs::create_dir(&directory).unwrap();
    let output = directory.join("出力.mid");
    assert!(output.as_os_str().encode_wide().count() >= 260);
    let args = args(&output);
    export_midi(&project, "First", ProjectRevision::ZERO, &args, false).unwrap();
    let first = std::fs::read(&output).unwrap();
    let receipt = export_midi(&project, "Changed", ProjectRevision::ZERO, &args, true).unwrap();
    let after = std::fs::read(&output).unwrap();
    assert_ne!(first, after);
    assert_eq!(receipt.blake3, blake3::hash(&after).to_hex().as_str());
    assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1);
}

#[test]
fn muted_tracks_and_clips_are_opt_in_and_solo_does_not_filter() {
    let project = fixture(vec![
        track(1, 0, false, false, false),
        track(2, 0, false, false, false),
        track(3, 0, true, false, false),
        track(4, 0, false, true, false),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("muted.mid"));
    assert_eq!(
        export_midi(&project, "Song", ProjectRevision::new(0), &args, false)
            .unwrap()
            .notes,
        2
    );
    args.include_muted = true;
    assert_eq!(
        export_midi(&project, "Song", ProjectRevision::new(0), &args, true)
            .unwrap()
            .notes,
        4
    );
}

#[test]
fn automatic_channels_skip_drums_and_cycle_without_changing_explicit_channels() {
    let project = fixture(
        (1..=19)
            .map(|n| track(n, if n == 3 { 12 } else { 0 }, false, false, n == 2))
            .collect(),
    );
    let dir = tempfile::tempdir().unwrap();
    let args = args(&dir.path().join("channels.mid"));
    let result = export_midi(&project, "Song", ProjectRevision::new(0), &args, false).unwrap();
    let midi = MidiFile::read(&args.output_path).unwrap();
    let expected = [
        0, 9, 12, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15, 0, 1,
    ];
    let mut expected_receipt_channels = expected.map(Some);
    // Playback initializes channel zero even on a track whose notes use only channel 12.
    expected_receipt_channels[2] = None;
    assert_eq!(
        result.tracks.iter().map(|x| x.channel).collect::<Vec<_>>(),
        expected_receipt_channels
    );
    let mut expected_first_event_channels = expected;
    expected_first_event_channels[2] = 0;
    assert_eq!(
        midi.tracks[1..]
            .iter()
            .map(|x| (x.notes[0].channel, x.events[0].channel))
            .collect::<Vec<_>>(),
        expected
            .into_iter()
            .zip(expected_first_event_channels)
            .collect::<Vec<_>>()
    );
}

#[test]
fn empty_loop_is_rejected_without_creating_a_file() {
    let source = fixture(vec![track(1, 0, false, false, false)]);
    let project = Project::with_project_state(
        source.meta().clone(),
        source.tracks().to_vec(),
        MixerState::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        LoopRegion::new(false, 0, 0).unwrap(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("empty-loop.mid"));
    args.range_kind = MidiExportRangeKind::Loop;
    assert!(matches!(
        export_midi(&project, "Song", ProjectRevision::ZERO, &args, false),
        Err(MidiExportError::InvalidRange)
    ));
    assert!(!args.output_path.exists());
}

#[test]
fn selected_tracks_keep_arrangement_order() {
    let project = fixture((1..=3).map(|n| track(n, 0, false, false, false)).collect());
    let dir = tempfile::tempdir().unwrap();
    let mut args = args(&dir.path().join("selection.mid"));
    let first = project.tracks()[0].id();
    let last = project.tracks()[2].id();
    args.track_ids = Some(vec![last, first, last]);
    let result = export_midi(&project, "Song", ProjectRevision::ZERO, &args, false).unwrap();
    assert_eq!(
        result.tracks.iter().map(|t| t.track_id).collect::<Vec<_>>(),
        [first, last]
    );
    let file = MidiFile::read(&result.path).unwrap();
    assert_eq!(
        file.tracks
            .iter()
            .map(|t| t.name.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["Song", "Part 1", "Part 3"]
    );
}

#[cfg(unix)]
#[test]
fn no_clobber_keeps_a_dangling_symlink() {
    let project = fixture(vec![track(1, 0, false, false, false)]);
    let dir = tempfile::tempdir().unwrap();
    let args = args(&dir.path().join("already-present.mid"));
    let absent = dir.path().join("absent.mid");
    std::os::unix::fs::symlink(&absent, &args.output_path).unwrap();
    assert!(matches!(
        export_midi(&project, "Song", ProjectRevision::ZERO, &args, false),
        Err(MidiExportError::OutputExists)
    ));
    assert_eq!(std::fs::read_link(&args.output_path).unwrap(), absent);
    assert!(!absent.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
