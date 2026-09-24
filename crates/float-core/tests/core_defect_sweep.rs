//! Regression coverage for float-core defects found in the repo-wide issue sweep.

use float_core::{
    Actor, AddAutomationPoint, AddClip, AddMarker, AddNotes, ApplyBatchResult, ApplyContext,
    AudioClipContent, Batch, BeatTick, ClearAutomation, ClipContent, ClipExtent, ClipId,
    ClipPlacement, Command, CommandBus, CommandError, CommandPolicy, CreativeIntentId, CurveShape,
    DiffTarget, HumanizeNotes, InsertEffect, InstanceId, IntentScope, IntentStatement,
    LoadPluginPreset, MarkerId, MediaAsset, MediaId, MediaStorageMode, MidiClipContent, MixerState,
    Note, PermissionLevel, Project, ProjectId, ProjectMeta, QuantizeNotes, ReplacePluginChain,
    SampleTime, SetAutomationCurve, SetCreativeIntent, StretchMode, TempoChangeId, TempoMap,
    TimeSignature, Timestamp, Track, TrackId, TrackKind, TransposeNotes,
};
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::new(
            PermissionLevel::ExecuteDestructiveRequiresConfirm,
            true,
            true,
            Vec::new(),
            64,
        ),
    )
    .with_confirmation(true)
}

fn empty_project(sample_rate: u32, tracks: Vec<Track>, pool: Vec<MediaAsset>) -> Project {
    Project::new(
        ProjectMeta::new(
            2,
            ProjectId::from_uuid(id(1)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::default(),
        pool,
    )
    .unwrap()
}

fn note(start: i64, key: u8) -> Note {
    Note {
        start: BeatTick::new(start).unwrap(),
        len: BeatTick::new(100).unwrap(),
        key,
        velocity: 100,
    }
}

const MIDI_TRACK: u128 = 10;
const MIDI_CLIP: u128 = 11;

fn midi_bus(notes: Vec<Note>) -> CommandBus {
    let track = TrackId::from_uuid(id(MIDI_TRACK));
    let mut bus = CommandBus::new(empty_project(
        48_000,
        vec![Track::new(track, TrackKind::Midi, "MIDI")],
        Vec::new(),
    ));
    bus.apply_batch(
        Batch::new(
            "add midi clip",
            vec![Command::AddClip(AddClip {
                track,
                clip: ClipId::from_uuid(id(MIDI_CLIP)),
                placement: ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                extent: ClipExtent::Musical {
                    len: BeatTick::new(3_840_000).unwrap(),
                },
                content: ClipContent::Midi(MidiClipContent {
                    notes,
                    events: Vec::new(),
                    local_start: BeatTick::ZERO,
                    local_len: BeatTick::new(3_840_000).unwrap(),
                }),
            })],
        ),
        context(),
    )
    .unwrap();
    bus
}

fn midi_notes(bus: &CommandBus) -> Vec<Note> {
    let (_, clip) = bus
        .project()
        .clip(ClipId::from_uuid(id(MIDI_CLIP)))
        .unwrap();
    let ClipContent::Midi(midi) = &clip.content else {
        panic!("clip must stay MIDI");
    };
    midi.notes.clone()
}

#[test]
fn tempo_map_resample_uses_the_same_per_segment_rounding_as_validation() {
    // At 48 kHz / 120 BPM one tick is 0.025 samples, so 16 ticks round to zero per segment.
    // Accumulating the unrounded offsets instead (0.4 + 0.4 = 0.8 -> 1) produced an anchor
    // that `TempoMap::new` rejects as discontinuous, so resampling failed outright.
    let map = TempoMap::constant(44_100, 120.0)
        .unwrap()
        .add_change(
            TempoChangeId::from_uuid(id(1)),
            BeatTick::new(16).unwrap(),
            120.0,
        )
        .unwrap()
        .add_change(
            TempoChangeId::from_uuid(id(2)),
            BeatTick::new(32).unwrap(),
            90.0,
        )
        .unwrap();

    let resampled = map.resample(48_000).expect("resample must stay valid");
    let rebuilt = TempoMap::constant(48_000, 120.0)
        .unwrap()
        .add_change(
            TempoChangeId::from_uuid(id(1)),
            BeatTick::new(16).unwrap(),
            120.0,
        )
        .unwrap()
        .add_change(
            TempoChangeId::from_uuid(id(2)),
            BeatTick::new(32).unwrap(),
            90.0,
        )
        .unwrap();
    assert_eq!(resampled, rebuilt);
}

#[test]
fn project_resample_scales_every_sample_domain_position() {
    let track = TrackId::from_uuid(id(20));
    let clip = ClipId::from_uuid(id(21));
    let media = MediaId::from_uuid(id(22));
    let marker = MarkerId::from_uuid(id(23));
    let intent = CreativeIntentId::from_uuid(id(24));
    let asset = MediaAsset::new(
        media,
        None,
        "media/proxy/hash-48000.wav".to_owned(),
        "hash".to_owned(),
        MediaStorageMode::CopiedOriginal,
    );
    let mut bus = CommandBus::new(empty_project(
        48_000,
        vec![Track::new(track, TrackKind::Audio, "Audio")],
        vec![asset],
    ));
    bus.apply_batch(
        Batch::new(
            "seed sample-domain state",
            vec![
                Command::AddClip(AddClip {
                    track,
                    clip,
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::new(48_000).unwrap(),
                    },
                    extent: ClipExtent::samples(48_000).unwrap(),
                    content: ClipContent::Audio(
                        AudioClipContent::new(
                            media,
                            SampleTime::new(4_800).unwrap(),
                            48_000,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                }),
                Command::AddMarker(AddMarker {
                    marker_id: marker,
                    name: "Chorus".to_owned(),
                    position: ClipPlacement::Absolute {
                        start: SampleTime::new(96_000).unwrap(),
                    },
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: format!("track:{}:fader", track.as_uuid()),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(24_000).unwrap(),
                    },
                    value: -6.0,
                    curve: None,
                }),
                Command::SetCreativeIntent(SetCreativeIntent {
                    intent,
                    scope: IntentScope::Section {
                        track: Some(track),
                        start_sample: 48_000,
                        end_sample: 96_000,
                    },
                    statement: IntentStatement {
                        text: "brighter chorus".to_owned(),
                        timestamp_ms: 0,
                    },
                    preference_log: Vec::new(),
                }),
            ],
        ),
        context(),
    )
    .unwrap();

    let resampled = bus.project().resample(24_000).unwrap();

    let (_, resampled_clip) = resampled.clip(clip).unwrap();
    assert_eq!(
        resampled_clip.placement,
        ClipPlacement::Absolute {
            start: SampleTime::new(24_000).unwrap()
        }
    );
    assert_eq!(resampled_clip.extent, ClipExtent::Samples { len: 24_000 });
    let ClipContent::Audio(audio) = &resampled_clip.content else {
        panic!("clip must stay audio");
    };
    // The media proxy is re-rendered at the new rate, so its source range must follow.
    assert_eq!(audio.source_start, SampleTime::new(2_400).unwrap());
    assert_eq!(audio.source_len, 24_000);

    assert_eq!(
        resampled.markers()[0].position,
        ClipPlacement::Absolute {
            start: SampleTime::new(48_000).unwrap()
        }
    );
    let lane = &resampled.track(track).unwrap().automation()[0];
    assert_eq!(
        lane.points()[0].at,
        ClipPlacement::Absolute {
            start: SampleTime::new(12_000).unwrap()
        }
    );
    assert_eq!(
        resampled.creative_intent(intent).unwrap().scope(),
        &IntentScope::Section {
            track: Some(track),
            start_sample: 24_000,
            end_sample: 48_000,
        }
    );
}

#[test]
fn quantize_rejects_a_zero_grid_instead_of_collapsing_notes_to_zero() {
    let original = note(500_000, 60);
    let mut bus = midi_bus(vec![original]);
    let error = bus
        .apply_batch(
            Batch::new(
                "quantize",
                vec![Command::QuantizeNotes(QuantizeNotes {
                    clip_id: ClipId::from_uuid(id(MIDI_CLIP)),
                    note_ids: vec![original],
                    grid: BeatTick::ZERO,
                    strength: 1.0,
                })],
            ),
            context(),
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::Clip(_)), "{error:?}");
    assert_eq!(midi_notes(&bus), vec![original]);
}

#[test]
fn humanize_with_an_extreme_timing_range_does_not_overflow() {
    let original = note(1_000, 60);
    // Small seeds start the LCG near zero (a negative offset). These seeds yield bilateral
    // draws of about -1.0, +0.2, +0.6 and +0.9; the positive ones previously overflowed
    // `start + offset` once the huge range saturated the offset to `i64::MAX`.
    for seed in [0, 6_649_372_309_953, 8_865_829_746_604, 10_528_172_824_093] {
        let mut bus = midi_bus(vec![original]);
        let result = bus.apply_batch(
            Batch::new(
                "humanize",
                vec![Command::HumanizeNotes(HumanizeNotes {
                    clip_id: ClipId::from_uuid(id(MIDI_CLIP)),
                    note_ids: vec![original],
                    timing_range: 1.0e30,
                    velocity_range: 1.0e30,
                    seed,
                })],
            ),
            context(),
        );
        assert!(result.is_ok(), "seed {seed}: {result:?}");
        let notes = midi_notes(&bus);
        assert_eq!(notes.len(), 1, "humanize must never drop notes");
        assert!((1..=127).contains(&notes[0].velocity));
    }
}

#[test]
fn transpose_with_an_extreme_semitone_count_clamps_without_overflow() {
    let original = note(0, 60);
    for (semitones, expected) in [(i32::MAX, 127), (i32::MIN, 0)] {
        let mut bus = midi_bus(vec![original]);
        bus.apply_batch(
            Batch::new(
                "transpose",
                vec![Command::TransposeNotes(TransposeNotes {
                    clip_id: ClipId::from_uuid(id(MIDI_CLIP)),
                    note_ids: vec![original],
                    semitones,
                })],
            ),
            context(),
        )
        .unwrap();
        assert_eq!(midi_notes(&bus)[0].key, expected);
    }
}

#[test]
fn add_notes_rejects_keys_outside_the_midi_range() {
    let mut bus = midi_bus(Vec::new());
    let error = bus
        .apply_batch(
            Batch::new(
                "add note",
                vec![Command::AddNotes(AddNotes {
                    clip: ClipId::from_uuid(id(MIDI_CLIP)),
                    notes: vec![note(0, 200)],
                })],
            ),
            context(),
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::Clip(_)), "{error:?}");
    assert!(midi_notes(&bus).is_empty());
}

#[test]
fn add_clip_rejects_midi_notes_that_add_notes_would_reject() {
    let track = TrackId::from_uuid(id(30));
    let mut bus = CommandBus::new(empty_project(
        48_000,
        vec![Track::new(track, TrackKind::Midi, "MIDI")],
        Vec::new(),
    ));
    let silent = Note {
        velocity: 0,
        ..note(0, 60)
    };
    for invalid in [note(0, 128), silent] {
        let error = bus
            .apply_batch(
                Batch::new(
                    "add clip",
                    vec![Command::AddClip(AddClip {
                        track,
                        clip: ClipId::from_uuid(id(31)),
                        placement: ClipPlacement::Musical {
                            start: BeatTick::ZERO,
                        },
                        extent: ClipExtent::Musical {
                            len: BeatTick::new(960_000).unwrap(),
                        },
                        content: ClipContent::Midi(MidiClipContent {
                            notes: vec![invalid],
                            events: Vec::new(),
                            local_start: BeatTick::ZERO,
                            local_len: BeatTick::new(960_000).unwrap(),
                        }),
                    })],
                ),
                context(),
            )
            .unwrap_err();
        assert!(matches!(error, CommandError::Clip(_)), "{error:?}");
    }
    assert!(bus.project().track(track).unwrap().clips().is_empty());
}

fn committed_targets(bus: &mut CommandBus, command: Command) -> Vec<DiffTarget> {
    let result = bus
        .apply_batch(Batch::new("edit", vec![command]), context())
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("execute context must commit");
    };
    assert!(
        commit.structured_diff().impact().affected_entities() > 0,
        "committed edits must count toward the diff budget"
    );
    commit
        .structured_diff()
        .changes()
        .iter()
        .map(|change| change.target)
        .collect()
}

#[test]
fn plugin_and_automation_commands_produce_structured_diffs() {
    let track = TrackId::from_uuid(id(40));
    let instance = InstanceId::from_uuid(id(41));
    let mut bus = CommandBus::new(empty_project(
        48_000,
        vec![Track::new(track, TrackKind::Audio, "Audio")],
        Vec::new(),
    ));
    let fader = format!("track:{}:fader", track.as_uuid());

    assert_eq!(
        committed_targets(
            &mut bus,
            Command::InsertEffect(InsertEffect {
                track,
                instance,
                plugin_id: "clap:com.example.eq".to_owned(),
                at: 0,
            }),
        ),
        vec![DiffTarget::Effect(instance)]
    );
    assert_eq!(
        committed_targets(
            &mut bus,
            Command::LoadPluginPreset(LoadPluginPreset {
                instance,
                preset_ref: "preset-hash".to_owned(),
            }),
        ),
        vec![DiffTarget::Effect(instance)]
    );
    assert_eq!(
        committed_targets(
            &mut bus,
            Command::AddAutomationPoint(AddAutomationPoint {
                target: fader.clone(),
                at: ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                value: -3.0,
                curve: None,
            }),
        ),
        vec![DiffTarget::Track(track)]
    );
    assert_eq!(
        committed_targets(
            &mut bus,
            Command::SetAutomationCurve(SetAutomationCurve {
                target: fader.clone(),
                point_index: 0,
                curve: CurveShape::Hold,
            }),
        ),
        vec![DiffTarget::Track(track)]
    );
    assert_eq!(
        committed_targets(
            &mut bus,
            Command::ClearAutomation(ClearAutomation {
                target: fader,
                range: None,
            }),
        ),
        vec![DiffTarget::Track(track)]
    );
    assert_eq!(
        committed_targets(
            &mut bus,
            Command::ReplacePluginChain(ReplacePluginChain {
                track,
                plugin_ids: vec!["clap:com.example.comp".to_owned()],
            }),
        ),
        vec![DiffTarget::Track(track)]
    );
}
