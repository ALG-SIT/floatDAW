use super::*;
use float_core::{
    Clip, ClipFades, ClipId, Db, LoopRegion, MidiClipContent, MidiEvent, MixerState, Note,
    ProjectId, ProjectMeta, ProjectRevision, Track, TrackMixState,
};
use float_media::{MidiExportArgs, MidiExportRangeKind, MidiFile, export_midi};

fn beat(quarters: i64) -> BeatTick {
    BeatTick::new(quarters * TICKS_PER_QUARTER).unwrap()
}

fn chase_project(events: Vec<MidiEvent>, note_channel: u8, pitch_bend_range: u8) -> Project {
    let tempo = TempoMap::constant(48_000, 120.0).unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0x0136_0001)),
        ClipPlacement::Musical { start: beat(0) },
        ClipExtent::Musical { len: beat(8) },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::with_channel(beat(4), beat(1), 60, 90, note_channel)],
            events,
            local_start: beat(0),
            local_len: beat(8),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0x0136_0002)),
        TrackKind::Midi,
        "Chase",
        vec![clip],
        Vec::new(),
        Vec::new(),
        TrackMixState::default(),
    )
    .with_pitch_bend_range(pitch_bend_range)
    .unwrap();
    let cycle = LoopRegion::new(
        true,
        tempo.beat_to_sample(beat(4)).get() as u64,
        tempo.beat_to_sample(beat(8)).get() as u64,
    )
    .unwrap();
    Project::with_project_state(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x0136_0003)),
            48_000,
            tempo,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        cycle,
    )
    .unwrap()
}

fn assert_export_chase_matches_playback(
    project: &Project,
    range_kind: MidiExportRangeKind,
) -> Vec<(u64, u8, MidiEventKind)> {
    let graph = GraphCompiler::default()
        .compile(project, &PlaybackMedia::new(), 1)
        .unwrap();
    let source_sample = match range_kind {
        MidiExportRangeKind::All => 0,
        MidiExportRangeKind::Loop => project.loop_region().start() as i64,
    };
    let mut playback = Vec::new();
    graph.tracks[0].for_each_controller_chase(source_sample, |channel, kind| {
        playback.push((channel, kind));
    });

    let dir = tempfile::tempdir().unwrap();
    let args = MidiExportArgs {
        output_path: dir.path().join("chase.mid"),
        track_ids: None,
        include_muted: false,
        range_kind,
    };
    let result = export_midi(project, "Song", ProjectRevision::ZERO, &args, false).unwrap();
    let automatic = project.tracks()[0]
        .clips()
        .iter()
        .all(|clip| match &clip.content {
            ClipContent::Midi(midi) => {
                midi.notes.iter().all(|note| note.channel == 0)
                    && midi.events.iter().all(|event| event.channel == 0)
            }
            ClipContent::Audio(_) => true,
        })
        .then(|| result.tracks[0].channel)
        .flatten();
    let expected: Vec<_> = playback
        .into_iter()
        .map(|(channel, kind)| (0, automatic.unwrap_or(channel), kind))
        .collect();
    let bytes = std::fs::read(&result.path).unwrap();
    let parsed = MidiFile::parse(&bytes).unwrap();
    let actual: Vec<_> = parsed.tracks[1]
        .events
        .iter()
        .filter(|event| event.tick == 0)
        .take(expected.len())
        .map(|event| (event.tick, event.channel, event.kind))
        .collect();
    assert_eq!(actual, expected, "{range_kind:?}");
    actual
}

#[test]
fn loop_export_chases_reset_for_cc_first_seen_after_loop_start() {
    let project = chase_project(
        vec![MidiEvent::new(
            beat(5),
            MidiEventKind::ControlChange {
                controller: 7,
                value: 100,
            },
        )],
        0,
        2,
    );
    assert_export_chase_matches_playback(&project, MidiExportRangeKind::Loop);
}

#[test]
fn loop_export_preserves_first_appearance_order_for_rpn_chase() {
    let project = chase_project(
        [101, 100, 6]
            .into_iter()
            .map(|controller| {
                MidiEvent::new(
                    beat(2),
                    MidiEventKind::ControlChange {
                        controller,
                        value: if controller == 6 { 12 } else { 0 },
                    },
                )
            })
            .collect(),
        0,
        12,
    );
    assert_export_chase_matches_playback(&project, MidiExportRangeKind::Loop);
}

#[test]
fn loop_export_matches_program_sustain_and_bend_chase() {
    let project = chase_project(
        vec![
            MidiEvent::new(beat(1), MidiEventKind::ProgramChange { program: 9 }),
            MidiEvent::new(
                beat(1),
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            MidiEvent::new(beat(2), MidiEventKind::PitchBend { value: 9_321 }),
        ],
        0,
        2,
    );
    assert_export_chase_matches_playback(&project, MidiExportRangeKind::Loop);
}

#[test]
fn loop_export_matches_playback_channel_zero_when_track_does_not_use_it() {
    let project = chase_project(
        vec![MidiEvent::with_channel(
            beat(2),
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            5,
        )],
        5,
        12,
    );
    assert_export_chase_matches_playback(&project, MidiExportRangeKind::Loop);
}

#[test]
fn future_cc_initial_values_match_playback_and_smf() {
    let defaults = [(7, 100), (8, 64), (10, 64), (11, 127), (1, 0), (64, 0)];
    let events = defaults
        .iter()
        .map(|&(controller, _)| {
            MidiEvent::new(
                beat(5),
                MidiEventKind::ControlChange {
                    controller,
                    value: 23,
                },
            )
        })
        .collect();
    let project = chase_project(events, 0, 2);
    for range in [MidiExportRangeKind::All, MidiExportRangeKind::Loop] {
        let initial = assert_export_chase_matches_playback(&project, range);
        let values: Vec<_> = initial
            .iter()
            .filter_map(|&(_, _, kind)| match kind {
                MidiEventKind::ControlChange { controller, value }
                    if defaults.iter().any(|&(cc, _)| cc == controller) =>
                {
                    Some((controller, value))
                }
                _ => None,
            })
            .collect();
        assert_eq!(values, defaults);
    }
}
