//! Phase 0 save transaction, load rule, and schema roundtrip acceptance tests.

use std::fs;

use float_core::{
    AudioClipContent, AutomationLane, AutomationLaneId, AutomationTarget, BeatTick, Clip,
    ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, CreativeIntent, CreativeIntentId,
    CurveShape, Db, DurationValue, EffectInstance, Fade, FadeCurve, InstanceId, IntentScope,
    IntentStatement, LoopRegion, MediaAsset, MediaId, MediaStorageMode, MeterChangeId,
    MidiClipContent, MidiEvent, MidiEventKind, MixerState, Note, Pan, PluginBackendKind,
    PreferenceAction, PreferenceEvent, Project, ProjectId, ProjectMeta, ProjectRevision,
    SampleTime, SendRoute, StretchMode, TempoMap, TimeSignature, Track, TrackId, TrackKind,
    TrackMixState,
};
use float_persist::{
    BackupFailureReason, CurrentFailureReason, LoadDecision, RecoveryReason, SCHEMA_VERSION,
    deserialize_project_json, load_project, save_project, serialize_project_json,
};
use proptest::prelude::*;
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;

const PROPERTY_CASES: u32 = 64;

fn project_id(value: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

fn instance_id(value: u128) -> InstanceId {
    InstanceId::from_uuid(Uuid::from_u128(value))
}

fn lane_id(value: u128) -> AutomationLaneId {
    AutomationLaneId::from_uuid(Uuid::from_u128(value))
}

#[allow(clippy::too_many_arguments)]
fn generated_project(
    name_suffix: u32,
    bpm: f64,
    rate: f64,
    gain: f64,
    pan: f64,
    absolute_start: i64,
    sample_len: i64,
    beat_start: i64,
    beat_len: i64,
) -> Project {
    let pool = vec![
        MediaAsset::new(
            media_id(100),
            Some("media/original/copied.wav".into()),
            "media/proxy/copied.wav",
            "hash-copied",
            MediaStorageMode::CopiedOriginal,
        ),
        MediaAsset::new(
            media_id(101),
            Some("/external/rate.wav".into()),
            "media/proxy/rate.wav",
            "hash-external",
            MediaStorageMode::ExternalOriginalWithProxy,
        ),
        MediaAsset::new(
            media_id(102),
            None,
            "media/proxy/recovered.wav",
            "hash-recovered",
            MediaStorageMode::ProxyOnlyRecovered,
        ),
    ];

    let absolute_none = Clip::new(
        clip_id(1_000),
        ClipPlacement::Absolute {
            start: SampleTime::new(absolute_start).unwrap(),
        },
        ClipExtent::samples(sample_len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id(100),
                SampleTime::new(absolute_start / 2).unwrap(),
                sample_len.saturating_mul(2),
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::new(gain).unwrap(),
    )
    .unwrap();

    let musical_rate = Clip::new(
        clip_id(1_001),
        ClipPlacement::Musical {
            start: BeatTick::new(beat_start).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(beat_len).unwrap(),
        },
        ClipContent::Audio(
            AudioClipContent::new(
                media_id(101),
                SampleTime::new(17).unwrap(),
                sample_len,
                StretchMode::rate(rate).unwrap(),
            )
            .unwrap(),
        ),
        ClipFades {
            fade_in: Some(
                Fade::new(
                    DurationValue::Musical(BeatTick::new(beat_len / 4).unwrap()),
                    FadeCurve::Linear,
                )
                .unwrap(),
            ),
            fade_out: None,
        },
        Db::new(-3.25).unwrap(),
    )
    .unwrap();

    let absolute_fit = Clip::new(
        clip_id(1_002),
        ClipPlacement::Absolute {
            start: SampleTime::new(absolute_start.saturating_add(sample_len)).unwrap(),
        },
        ClipExtent::samples(sample_len.saturating_mul(2)).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id(102),
                SampleTime::ZERO,
                sample_len,
                StretchMode::FitMusicalLength,
            )
            .unwrap(),
        ),
        ClipFades {
            fade_in: None,
            fade_out: Some(
                Fade::new(
                    DurationValue::Samples(sample_len / 3),
                    FadeCurve::EqualPower,
                )
                .unwrap(),
            ),
        },
        Db::new(1.5).unwrap(),
    )
    .unwrap();

    let midi = Clip::new(
        clip_id(1_003),
        ClipPlacement::Musical {
            start: BeatTick::new(beat_start / 2).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(beat_len).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note {
                start: BeatTick::new(beat_len / 8).unwrap(),
                len: BeatTick::new(beat_len / 4).unwrap(),
                key: 64,
                velocity: 100,
                channel: 0,
            }],
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(beat_len).unwrap(),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();

    let tracks = vec![
        Track::from_parts(
            track_id(1),
            TrackKind::Audio,
            format!("Absolute {name_suffix}"),
            vec![absolute_none],
            vec![EffectInstance::placeholder(instance_id(500))],
            vec![AutomationLane::placeholder(lane_id(600))],
            TrackMixState {
                volume: Db::new(gain).unwrap(),
                pan: Pan::new(pan).unwrap(),
                mute: name_suffix.is_multiple_of(2),
                solo: false,
            },
        ),
        Track::with_clips(
            track_id(2),
            TrackKind::Audio,
            "Musical rate",
            vec![musical_rate],
            TrackMixState::default(),
        ),
        Track::with_clips(
            track_id(3),
            TrackKind::Audio,
            "Absolute fit",
            vec![absolute_fit],
            TrackMixState::default(),
        ),
        Track::with_clips(
            track_id(4),
            TrackKind::Midi,
            "MIDI",
            vec![midi],
            TrackMixState::default(),
        ),
        Track::new(track_id(9), TrackKind::Master, "Master"),
    ];
    let meta = ProjectMeta::new(
        SCHEMA_VERSION,
        project_id(42),
        48_000,
        TempoMap::constant(48_000, bpm).unwrap(),
        TimeSignature::new(7, 8).unwrap(),
    )
    .unwrap();
    Project::new(meta, tracks, MixerState::new(Some(track_id(9))), pool).unwrap()
}

fn simple_project(name: &str) -> Project {
    let meta = ProjectMeta::new(
        SCHEMA_VERSION,
        project_id(7),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![Track::new(track_id(7), TrackKind::Audio, name)],
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

#[test]
fn creative_intents_round_trip_through_project_json() {
    let base = simple_project("intent track");
    let track = base.tracks()[0].id();
    let intent = CreativeIntent::from_parts(
        CreativeIntentId::from_uuid(Uuid::from_u128(0x24)),
        IntentScope::Track { track },
        IntentStatement {
            text: "warmer chorus lift".to_owned(),
            timestamp_ms: 10,
        },
        None,
        vec![PreferenceEvent {
            action: PreferenceAction::Refined(float_core::RefineRouting::Replace),
            timestamp_ms: 11,
            note: Some("kept as derived cache".to_owned()),
        }],
    );
    let project = Project::with_creative_intents(
        base.meta().clone(),
        base.tracks().to_vec(),
        base.mixer().clone(),
        base.pool().to_vec(),
        vec![intent.clone()],
    )
    .unwrap();

    let bytes = serialize_project_json(&project, ProjectRevision::new(7), "0.1.0").unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["creative_intents"][0]["vector"], Value::Null);
    let loaded = deserialize_project_json(&bytes).unwrap();
    assert_eq!(loaded.revision(), ProjectRevision::new(7));
    assert_eq!(loaded.project().creative_intents(), &[intent]);
    assert!(loaded.project().creative_intents()[0].vector().is_none());
}

#[test]
fn region_edges_upgrade_schema_13_and_restore_after_disk_roundtrip() {
    use float_core::{
        Actor, ApplyContext, Batch, Command, CommandBus, CommandPolicy, Edge, PermissionLevel,
        Timestamp, TrimClip,
    };
    let project = generated_project(1, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 3840);
    let mut old: Value = serde_json::from_slice(
        &serialize_project_json(&project, ProjectRevision::ZERO, "test").unwrap(),
    )
    .unwrap();
    old["schema_version"] = 13.into();
    let mut bus = CommandBus::new(
        deserialize_project_json(&serde_json::to_vec(&old).unwrap())
            .unwrap()
            .into_project(),
    );
    let resize = |bus: &mut CommandBus, edge, len| {
        let trim = Command::TrimClip(TrimClip {
            clip: clip_id(1_003),
            edge,
            new_length: DurationValue::Musical(BeatTick::new(len).unwrap()),
        });
        bus.apply_batch(
            Batch::new("window", vec![trim]),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    };
    resize(&mut bus, Edge::End, 240);
    let dir = TempDir::new().unwrap();
    save_project(dir.path(), bus.project(), ProjectRevision::new(1), "test").unwrap();
    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let loaded = outcome.loaded().unwrap();
    assert_eq!(loaded.project(), bus.project());
    let mut bus = CommandBus::new(loaded.project().clone());
    resize(&mut bus, Edge::End, 3840);
    assert_eq!(
        bus.project().clip(clip_id(1_003)).unwrap().1.content,
        project.clip(clip_id(1_003)).unwrap().1.content
    );
    resize(&mut bus, Edge::LoopEnd, 5000);
    let bytes = serialize_project_json(bus.project(), ProjectRevision::new(3), "test").unwrap();
    let mut bus = CommandBus::new(deserialize_project_json(&bytes).unwrap().into_project());
    resize(&mut bus, Edge::LoopEnd, 8500);
    let ClipContent::Midi(midi) = &bus.project().clip(clip_id(1_003)).unwrap().1.content else {
        unreachable!()
    };
    assert_eq!(
        midi.notes.iter().map(|n| n.start.get()).collect::<Vec<_>>(),
        [480, 4320, 8160]
    );
}

#[test]
fn region_edges_restore_edited_midi_repeats_and_cc_after_disk_roundtrip() {
    use float_core::{
        Actor, AddMidiEvents, ApplyContext, Batch, Command, CommandBus, CommandPolicy, Edge,
        PermissionLevel, SetNoteVelocity, Timestamp, TrimClip,
    };
    let clip = clip_id(1_003);
    let project = generated_project(1, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 100);
    let mut bus = CommandBus::new(project);
    let tick = |value| BeatTick::new(value).unwrap();
    let resize = |edge, len| {
        Command::TrimClip(TrimClip {
            clip,
            edge,
            new_length: DurationValue::Musical(tick(len)),
        })
    };
    let apply = |bus: &mut CommandBus, commands| {
        bus.apply_batch(
            Batch::new("MIDI window", commands),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    };
    let cc = MidiEvent::with_channel(
        tick(20),
        MidiEventKind::ControlChange {
            controller: 11,
            value: 68,
        },
        3,
    );
    apply(
        &mut bus,
        vec![
            Command::AddMidiEvents(AddMidiEvents {
                clip,
                events: vec![cc],
            }),
            resize(Edge::LoopEnd, 300),
            resize(Edge::End, 150),
        ],
    );
    let ClipContent::Midi(before) = &bus.project().clip(clip).unwrap().1.content else {
        unreachable!()
    };
    let edited = before.notes[1];
    apply(
        &mut bus,
        vec![Command::SetNoteVelocity(SetNoteVelocity {
            clip,
            from: vec![edited],
            velocity: 55,
        })],
    );
    let dir = TempDir::new().unwrap();
    save_project(dir.path(), bus.project(), ProjectRevision::new(2), "test").unwrap();
    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let loaded = outcome.loaded().unwrap();
    assert_eq!(loaded.project(), bus.project());
    let mut bus = CommandBus::new(loaded.project().clone());
    apply(&mut bus, vec![resize(Edge::End, 350)]);
    let ClipContent::Midi(restored) = &bus.project().clip(clip).unwrap().1.content else {
        unreachable!()
    };
    assert_eq!(
        restored
            .notes
            .iter()
            .map(|n| (n.start.get(), n.velocity))
            .collect::<Vec<_>>(),
        [(12, 100), (112, 55), (212, 100)]
    );
    assert_eq!(
        restored.events,
        [20, 120, 220].map(|at| MidiEvent { at: tick(at), ..cc })
    );
}

#[test]
fn legacy_project_without_markers_or_clip_attributes_loads_with_defaults() {
    let project = generated_project(1, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(9), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(1);
    json["tempo_bpm"] = Value::from(120.0);
    json.as_object_mut().unwrap().remove("tempo_map");
    json.as_object_mut().unwrap().remove("markers");
    for track in json["tracks"].as_array_mut().unwrap() {
        for clip in track["clips"].as_array_mut().unwrap() {
            let clip = clip.as_object_mut().unwrap();
            clip.remove("muted");
            clip.remove("color");
            clip.remove("reversed");
        }
    }

    let legacy_bytes = serde_json::to_vec_pretty(&json).unwrap();
    let loaded = deserialize_project_json(&legacy_bytes).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert_eq!(loaded.project().meta().tempo_map().segments().len(), 1);
    assert!(loaded.project().markers().is_empty());
    for track in loaded.project().tracks() {
        for clip in track.clips() {
            assert!(!clip.muted);
            assert!(clip.color.is_none());
            assert!(!clip.reversed);
        }
    }
}

#[test]
fn schema_six_single_time_signature_migrates_to_origin_only_meter_map() {
    let project = generated_project(70, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(70), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(6);
    json.as_object_mut().unwrap().remove("meter_map");
    json["time_signature"] = serde_json::json!({
        "numerator": 7,
        "denominator": 8
    });

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert_eq!(loaded.project().meta().meter_map().segments().len(), 1);
    assert_eq!(
        loaded.project().meta().time_signature(),
        TimeSignature::new(7, 8).unwrap()
    );
}

#[test]
fn schema_fourteen_meter_migrates_ungrouped_and_new_schema_validates_groups() {
    let project = generated_project(72, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(72), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(14);
    assert!(
        json["meter_map"]["segments"][0]["time_signature"]
            .get("beat_groups")
            .is_none()
    );
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert_eq!(
        loaded.project().meta().time_signature(),
        project.meta().time_signature()
    );

    json["schema_version"] = Value::from(SCHEMA_VERSION);
    json["meter_map"]["segments"][0]["time_signature"] = serde_json::json!({
        "numerator": 5, "denominator": 8, "beat_groups": [3, 2]
    });
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        loaded.project().meta().time_signature(),
        TimeSignature::with_beat_groups(5, 8, &[3, 2]).unwrap()
    );
    json["meter_map"]["segments"][0]["time_signature"]["beat_groups"] = serde_json::json!([3, 1]);
    assert!(deserialize_project_json(&serde_json::to_vec(&json).unwrap()).is_err());
}

#[test]
fn schema_seven_positioned_meter_map_round_trips() {
    let project = generated_project(71, 120.0, 1.0, -1.0, 0.0, 0, 960, 0, 3_840);
    let meter_map = project
        .meta()
        .meter_map()
        .add_change(
            MeterChangeId::from_uuid(Uuid::from_u128(71)),
            BeatTick::new(4 * float_core::TICKS_PER_QUARTER).unwrap(),
            TimeSignature::new(3, 4).unwrap(),
        )
        .unwrap();
    let meta = ProjectMeta::with_meter_map(
        SCHEMA_VERSION,
        project.meta().project_id(),
        project.meta().sample_rate(),
        project.meta().tempo_map().clone(),
        meter_map,
    )
    .unwrap();
    let project = Project::with_project_state(
        meta,
        project.tracks().to_vec(),
        project.mixer().clone(),
        project.pool().to_vec(),
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        project.loop_region(),
    )
    .unwrap();

    let bytes = serialize_project_json(&project, ProjectRevision::new(71), "0.1.0").unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(json.get("meter_map").is_some());
    assert!(json.get("time_signature").is_none());
    let loaded = deserialize_project_json(&bytes).unwrap();
    assert_eq!(
        loaded.project().meta().meter_map(),
        project.meta().meter_map()
    );
}

#[test]
fn schema_five_midi_clip_without_events_migrates_to_empty_events() {
    let project = generated_project(68, 120.0, 1.0, -3.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(68), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(5);
    json["tracks"][3]["clips"][0]["content"]["value"]
        .as_object_mut()
        .unwrap()
        .remove("events");

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    let ClipContent::Midi(midi) = &loaded.project().tracks()[3].clips()[0].content else {
        panic!("expected MIDI clip");
    };
    assert!(midi.events.is_empty());
}

#[test]
fn midi_channels_and_program_change_round_trip_in_current_schema() {
    let project = generated_project(680, 120.0, 1.0, -3.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(680), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    let expected = vec![
        MidiEvent {
            at: BeatTick::new(120).unwrap(),
            kind: MidiEventKind::PitchBend { value: 12_000 },
            channel: 0,
        },
        MidiEvent {
            at: BeatTick::new(240).unwrap(),
            kind: MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            channel: 0,
        },
        MidiEvent {
            at: BeatTick::new(360).unwrap(),
            kind: MidiEventKind::ProgramChange { program: 42 },
            channel: 9,
        },
    ];
    json["tracks"][3]["clips"][0]["content"]["value"]["events"] =
        serde_json::to_value(&expected).unwrap();

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    let ClipContent::Midi(midi) = &loaded.project().tracks()[3].clips()[0].content else {
        panic!("expected MIDI clip");
    };
    assert_eq!(midi.events, expected);
    let encoded =
        serialize_project_json(loaded.project(), loaded.revision(), loaded.app_version()).unwrap();
    let reloaded = deserialize_project_json(&encoded).unwrap();
    assert_eq!(reloaded.project(), loaded.project());
}

#[test]
fn schema_two_send_without_pre_fader_migrates_bit_exactly_to_post_fader() {
    let base = generated_project(65, 123.456, 1.125, -4.75, 0.25, 17, 960, 0, 3_840);
    let mut tracks = base.tracks().to_vec();
    tracks.push(Track::new(track_id(65), TrackKind::Bus, "Legacy bus"));
    let expected = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(
            base.mixer().master_track(),
            vec![SendRoute {
                source: track_id(1),
                destination: track_id(65),
                gain: Db::new(-7.125).unwrap(),
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        base.pool().to_vec(),
    )
    .unwrap();
    let bytes = serialize_project_json(&expected, ProjectRevision::new(65), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(2);
    json["mixer"]["sends"][0]
        .as_object_mut()
        .unwrap()
        .remove("pre_fader");

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    assert_eq!(loaded.project(), &expected);
    assert_eq!(
        loaded.project().mixer().sends()[0].gain.get().to_bits(),
        (-7.125_f64).to_bits()
    );
    assert!(!loaded.project().mixer().sends()[0].pre_fader);
}

#[test]
fn schema_three_without_cycle_fields_migrates_to_disabled_default() {
    let project = generated_project(64, 120.0, 1.0, -3.0, 0.0, 0, 960, 0, 3_840);
    let bytes = serialize_project_json(&project, ProjectRevision::new(64), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(3);
    let object = json.as_object_mut().unwrap();
    object.remove("loop_enabled");
    object.remove("loop_start");
    object.remove("loop_end");

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert_eq!(loaded.project().loop_region(), LoopRegion::default());
}

#[test]
fn cycle_region_round_trips_in_schema_four() {
    let base = generated_project(640, 120.0, 1.0, -3.0, 0.0, 0, 960, 0, 3_840);
    let project = Project::with_project_state(
        base.meta().clone(),
        base.tracks().to_vec(),
        base.mixer().clone(),
        base.pool().to_vec(),
        base.markers().to_vec(),
        base.creative_intents().to_vec(),
        LoopRegion::new(true, 12_345, 67_890).unwrap(),
    )
    .unwrap();
    let bytes = serialize_project_json(&project, ProjectRevision::new(640), "0.1.0").unwrap();
    let loaded = deserialize_project_json(&bytes).unwrap();
    assert_eq!(loaded.project().loop_region(), project.loop_region());
}

#[test]
fn schema_four_automation_without_kind_or_curve_migrates_to_plugin_linear() {
    let project = simple_project("legacy automation");
    let bytes = serialize_project_json(&project, ProjectRevision::new(67), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = Value::from(4);
    let instance = InstanceId::from_uuid(Uuid::from_u128(0x67));
    let lane = AutomationLaneId::from_uuid(Uuid::from_u128(0x6700));
    json["tracks"][0]["automation"] = serde_json::json!([{
        "id": lane,
        "target": {
            "instance_id": instance,
            "stable_slot_id": "legacy-slot",
            "plugin_id": {
                "backend": "built_in",
                "id": "float.eq"
            },
            "param_id": "mid_gain_db"
        },
        "timebase": "absolute_sample",
        "state": { "state": "active" },
        "points": [{
            "at": { "type": "absolute", "start": 12 },
            "value": -3.0
        }]
    }]);

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    let lane = &loaded.project().tracks()[0].automation()[0];
    assert!(matches!(
        lane.target(),
        AutomationTarget::Plugin {
            instance_id,
            param_id,
            ..
        } if *instance_id == instance && param_id == "mid_gain_db"
    ));
    assert_eq!(lane.points()[0].curve, CurveShape::Linear);
}

#[test]
fn retired_clap_stand_ins_load_as_builtin_processors() {
    let project = simple_project("legacy clap stand-ins");
    let bytes = serialize_project_json(&project, ProjectRevision::new(68), "0.1.0").unwrap();
    let mut json: Value = serde_json::from_slice(&bytes).unwrap();
    let eq = InstanceId::from_uuid(Uuid::from_u128(0x68_01));
    let comp = InstanceId::from_uuid(Uuid::from_u128(0x68_02));
    let self_clap = InstanceId::from_uuid(Uuid::from_u128(0x68_03));
    let slot = |id: InstanceId, backend: &str, plugin: &str| {
        serde_json::json!({
            "id": id,
            "plugin_id": { "backend": backend, "id": plugin },
            "stable_slot_id": format!("slot-{plugin}"),
            "params": { "mid_gain_db": -2.5 },
            "enabled": true
        })
    };
    json["tracks"][0]["chain"] = serde_json::json!([
        slot(eq, "clap", "float.eq"),
        slot(comp, "clap", "float.comp"),
        slot(self_clap, "clap", "dev.floatdaw.self-comp"),
    ]);
    json["tracks"][0]["automation"] = serde_json::json!([{
        "id": AutomationLaneId::from_uuid(Uuid::from_u128(0x68_10)),
        "target": {
            "kind": "plugin",
            "instance_id": eq,
            "stable_slot_id": "slot-float.eq",
            "plugin_id": { "backend": "clap", "id": "float.eq" },
            "param_id": "mid_gain_db"
        },
        "timebase": "absolute_sample",
        "state": { "state": "active" },
        "points": [{ "at": { "type": "absolute", "start": 0 }, "value": -2.5 }]
    }]);

    let loaded = deserialize_project_json(&serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    let track = &loaded.project().tracks()[0];
    let ids: Vec<_> = track
        .chain()
        .iter()
        .map(|effect| (effect.plugin_id().backend, effect.plugin_id().id.as_str()))
        .collect();
    assert_eq!(
        ids,
        [
            (PluginBackendKind::BuiltIn, "float.eq"),
            (PluginBackendKind::BuiltIn, "float.comp"),
            (PluginBackendKind::Clap, "dev.floatdaw.self-comp"),
        ]
    );
    assert_eq!(track.chain()[0].params().get("mid_gain_db"), Some(&-2.5));
    assert!(matches!(
        track.automation()[0].target(),
        AutomationTarget::Plugin { instance_id, plugin_id, .. }
            if *instance_id == eq && plugin_id.backend == PluginBackendKind::BuiltIn
    ));
}

fn project_dir(temp: &TempDir) -> std::path::PathBuf {
    temp.path().join("MySong.floatproj")
}

fn assert_loaded_name(outcome: &float_persist::LoadOutcome, expected: &str) {
    assert_eq!(
        outcome.loaded().unwrap().project().tracks()[0].name(),
        expected
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    #[test]
    fn save_load_roundtrip_preserves_complete_project(
        name_suffix in any::<u32>(),
        bpm in 20.0f64..=400.0,
        rate in 0.25f64..=4.0,
        gain in -90.0f64..=24.0,
        pan in -1.0f64..=1.0,
        absolute_start in 0..=2_000_000i64,
        sample_len in 12..=200_000i64,
        beat_start in 0..=10_000_000i64,
        beat_len in 8..=2_000_000i64,
        revision in any::<u64>(),
    ) {
        let project = generated_project(
            name_suffix,
            bpm,
            rate,
            gain,
            pan,
            absolute_start,
            sample_len,
            beat_start,
            beat_len,
        );
        let revision = ProjectRevision::new(revision);
        let temp = TempDir::new().unwrap();
        let dir = project_dir(&temp);

        save_project(&dir, &project, revision, "0.1.0-test").unwrap();
        let outcome = load_project(&dir);

        prop_assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
        let loaded = outcome.loaded().unwrap();
        prop_assert_eq!(loaded.project(), &project);
        prop_assert_eq!(loaded.revision(), revision);
        prop_assert_eq!(loaded.app_version(), "0.1.0-test");
    }
}

#[test]
fn crash_point_matrix_matches_phase0_load_rules() {
    let first = simple_project("first");
    let second = simple_project("second");

    let complete = TempDir::new().unwrap();
    let complete_dir = project_dir(&complete);
    save_project(&complete_dir, &first, ProjectRevision::new(1), "0.1.0").unwrap();
    assert_eq!(
        load_project(&complete_dir).decision(),
        &LoadDecision::UseCurrent
    );

    let tmp_only = TempDir::new().unwrap();
    let tmp_dir = project_dir(&tmp_only);
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::write(
        tmp_dir.join("project.json.tmp"),
        serialize_project_json(&first, ProjectRevision::new(1), "0.1.0").unwrap(),
    )
    .unwrap();
    assert_eq!(
        load_project(&tmp_dir).decision(),
        &LoadDecision::EnterRecovery {
            reason: RecoveryReason::NoValidProject {
                current: CurrentFailureReason::ManifestMissing,
                backup: BackupFailureReason::Missing,
            },
        }
    );

    let corrupt_current = TempDir::new().unwrap();
    let corrupt_current_dir = project_dir(&corrupt_current);
    save_project(
        &corrupt_current_dir,
        &first,
        ProjectRevision::new(1),
        "0.1.0",
    )
    .unwrap();
    save_project(
        &corrupt_current_dir,
        &second,
        ProjectRevision::new(2),
        "0.1.0",
    )
    .unwrap();
    fs::write(corrupt_current_dir.join("project.json"), b"{broken").unwrap();
    let outcome = load_project(&corrupt_current_dir);
    assert!(matches!(
        outcome.decision(),
        LoadDecision::UseProjectBak {
            reason: CurrentFailureReason::ProjectHashMismatch { .. }
        }
    ));
    assert_loaded_name(&outcome, "first");

    let stale_manifest = TempDir::new().unwrap();
    let stale_manifest_dir = project_dir(&stale_manifest);
    save_project(
        &stale_manifest_dir,
        &first,
        ProjectRevision::new(1),
        "0.1.0",
    )
    .unwrap();
    let old_manifest = fs::read(stale_manifest_dir.join("manifests/current.json")).unwrap();
    save_project(
        &stale_manifest_dir,
        &second,
        ProjectRevision::new(2),
        "0.1.0",
    )
    .unwrap();
    fs::write(
        stale_manifest_dir.join("manifests/current.json"),
        old_manifest,
    )
    .unwrap();
    let outcome = load_project(&stale_manifest_dir);
    assert!(matches!(
        outcome.decision(),
        LoadDecision::UseProjectBak {
            reason: CurrentFailureReason::ProjectHashMismatch { .. }
        }
    ));
    assert_loaded_name(&outcome, "first");

    let corrupt_manifest = TempDir::new().unwrap();
    let corrupt_manifest_dir = project_dir(&corrupt_manifest);
    save_project(
        &corrupt_manifest_dir,
        &first,
        ProjectRevision::new(1),
        "0.1.0",
    )
    .unwrap();
    save_project(
        &corrupt_manifest_dir,
        &second,
        ProjectRevision::new(2),
        "0.1.0",
    )
    .unwrap();
    fs::write(
        corrupt_manifest_dir.join("manifests/current.json"),
        b"not-json",
    )
    .unwrap();
    let outcome = load_project(&corrupt_manifest_dir);
    assert!(matches!(
        outcome.decision(),
        LoadDecision::UseProjectBak {
            reason: CurrentFailureReason::ManifestInvalid(_)
        }
    ));
    assert_loaded_name(&outcome, "first");
}

#[test]
fn hash_mismatch_never_silently_uses_current() {
    let first = simple_project("manifest project");
    let replacement = simple_project("uncommitted replacement");
    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);
    save_project(&dir, &first, ProjectRevision::new(1), "0.1.0").unwrap();
    fs::write(
        dir.join("project.json"),
        serialize_project_json(&replacement, ProjectRevision::new(2), "0.1.0").unwrap(),
    )
    .unwrap();

    let outcome = load_project(&dir);
    assert!(matches!(
        outcome.decision(),
        LoadDecision::EnterRecovery {
            reason: RecoveryReason::NoValidProject {
                current: CurrentFailureReason::ProjectHashMismatch { .. },
                backup: BackupFailureReason::Missing,
            }
        }
    ));
    assert!(outcome.loaded().is_none());
}

#[test]
fn backup_retains_exactly_the_previous_saved_generation() {
    let first = simple_project("generation one");
    let second = simple_project("generation two");
    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);

    save_project(&dir, &first, ProjectRevision::new(10), "0.1.0").unwrap();
    let first_bytes = fs::read(dir.join("project.json")).unwrap();
    save_project(&dir, &second, ProjectRevision::new(11), "0.1.0").unwrap();
    assert_eq!(fs::read(dir.join("project.json.bak")).unwrap(), first_bytes);
    fs::write(dir.join("project.json"), b"corrupt current").unwrap();

    let outcome = load_project(&dir);
    assert!(matches!(
        outcome.decision(),
        LoadDecision::UseProjectBak { .. }
    ));
    let loaded = outcome.loaded().unwrap();
    assert_eq!(loaded.project(), &first);
    assert_eq!(loaded.revision(), ProjectRevision::new(10));
}

fn assert_recovered_backup_survives_interrupted_save(
    corrupt: impl FnOnce(&std::path::Path, &[u8]) -> Vec<u8>,
) {
    use float_persist::{SaveControl, SaveError, SaveStep, save_project_with_observer};

    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);
    let first = simple_project("generation A");
    let second = simple_project("generation B");
    save_project(&dir, &first, ProjectRevision::new(1), "0.1.0").unwrap();
    save_project(&dir, &second, ProjectRevision::new(2), "0.1.0").unwrap();
    let backup_bytes = fs::read(dir.join("project.json.bak")).unwrap();
    let current_path = dir.join("project.json");
    fs::write(
        &current_path,
        corrupt(&dir, &fs::read(&current_path).unwrap()),
    )
    .unwrap();

    let recovered = load_project(&dir);
    assert!(matches!(
        recovered.decision(),
        LoadDecision::UseProjectBak { .. }
    ));
    let loaded = recovered.loaded().unwrap();
    assert_eq!(loaded.project(), &first);
    assert_eq!(loaded.revision(), ProjectRevision::new(1));
    let result = save_project_with_observer(
        &dir,
        loaded.project(),
        ProjectRevision::new(3),
        "0.1.0",
        0,
        &mut |step| {
            if step == SaveStep::PreserveBackup {
                SaveControl::Abort
            } else {
                SaveControl::Continue
            }
        },
    );
    assert!(matches!(
        result,
        Err(SaveError::Aborted {
            after: SaveStep::PreserveBackup
        })
    ));

    let reopened = load_project(&dir);
    assert!(matches!(
        reopened.decision(),
        LoadDecision::UseProjectBak { .. }
    ));
    assert_eq!(reopened.loaded().unwrap().project(), &first);
    assert_eq!(
        reopened.loaded().unwrap().revision(),
        ProjectRevision::new(1)
    );
    assert_eq!(
        fs::read(dir.join("project.json.bak")).unwrap(),
        backup_bytes
    );
}

#[test]
fn recovered_backup_survives_interrupted_save_with_malformed_current() {
    assert_recovered_backup_survives_interrupted_save(|_, _| b"{broken".to_vec());
}

#[test]
fn recovered_backup_survives_interrupted_save_with_core_invalid_current() {
    assert_recovered_backup_survives_interrupted_save(|_, bytes| {
        let mut json: Value = serde_json::from_slice(bytes).unwrap();
        let duplicate_track = json["tracks"][0].clone();
        json["tracks"].as_array_mut().unwrap().push(duplicate_track);
        let bytes = serde_json::to_vec_pretty(&json).unwrap();
        assert!(matches!(
            deserialize_project_json(&bytes),
            Err(float_persist::SchemaError::Project(_))
        ));
        bytes
    });
}

#[test]
fn recovered_backup_survives_interrupted_save_with_hash_mismatched_valid_current() {
    assert_recovered_backup_survives_interrupted_save(|_, bytes| {
        let replacement = simple_project("generation C");
        let bytes = serialize_project_json(
            &replacement,
            deserialize_project_json(bytes).unwrap().revision(),
            "0.1.0",
        )
        .unwrap();
        assert_eq!(
            deserialize_project_json(&bytes).unwrap().project(),
            &replacement
        );
        bytes
    });
}

#[test]
fn recovered_backup_survives_interrupted_save_with_manifest_revision_mismatch() {
    assert_recovered_backup_survives_interrupted_save(|dir, bytes| {
        let path = dir.join("manifests/current.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["project_revision"] = Value::from(99);
        fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        assert_eq!(
            load_project(dir).decision(),
            &LoadDecision::UseProjectBak {
                reason: CurrentFailureReason::ManifestMetadataMismatch,
            }
        );
        bytes.to_vec()
    });
}

#[test]
fn recovered_backup_survives_interrupted_save_with_missing_manifest() {
    assert_recovered_backup_survives_interrupted_save(|dir, bytes| {
        fs::remove_file(dir.join("manifests/current.json")).unwrap();
        bytes.to_vec()
    });
}

#[test]
fn recovered_backup_survives_interrupted_save_with_corrupt_manifest() {
    assert_recovered_backup_survives_interrupted_save(|dir, bytes| {
        fs::write(dir.join("manifests/current.json"), b"{broken").unwrap();
        bytes.to_vec()
    });
}

#[test]
fn manifest_hash_matches_exact_project_bytes() {
    let project = simple_project("hash");
    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);
    let result = save_project(&dir, &project, ProjectRevision::new(1), "0.1.0").unwrap();
    let bytes = fs::read(dir.join("project.json")).unwrap();

    assert_eq!(
        result.manifest().project_json_hash(),
        blake3::hash(&bytes).to_hex().as_str()
    );
}

#[test]
fn schema_eleven_project_loads_current_and_saves_as_twelve() {
    let project = simple_project("schema eleven");
    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);
    let revision = ProjectRevision::new(11);
    save_project(&dir, &project, revision, "0.1.0").unwrap();

    // Schema 11 predates track groups. Keep the manifest and its hash consistent
    // with the actual legacy project bytes, as in a previously saved project.
    let project_path = dir.join("project.json");
    let mut json: Value = serde_json::from_slice(&fs::read(&project_path).unwrap()).unwrap();
    json["schema_version"] = 11.into();
    json.as_object_mut().unwrap().remove("track_groups");
    let bytes = serde_json::to_vec_pretty(&json).unwrap();
    fs::write(&project_path, &bytes).unwrap();
    let manifest_path = dir.join("manifests/current.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["schema_version"] = 11.into();
    manifest["project_json_hash"] = blake3::hash(&bytes).to_hex().to_string().into();
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let outcome = load_project(&dir);
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let loaded = outcome.loaded().unwrap();
    assert_eq!(loaded.revision(), revision);
    assert_eq!(loaded.project(), &project);
    assert!(loaded.project().track_groups().is_empty());
    assert_eq!(loaded.project().mixer(), project.mixer());

    save_project(&dir, loaded.project(), revision, "0.1.0").unwrap();
    assert_eq!(fs::read(dir.join("project.json.bak")).unwrap(), bytes);
    let saved: Value = serde_json::from_slice(&fs::read(&project_path).unwrap()).unwrap();
    let saved_manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(saved["schema_version"], float_persist::SCHEMA_VERSION);
    assert_eq!(
        saved_manifest["schema_version"],
        float_persist::SCHEMA_VERSION
    );
    let reloaded = load_project(&dir);
    assert_eq!(reloaded.decision(), &LoadDecision::UseCurrent);
    assert_eq!(reloaded.loaded().unwrap().project(), &project);
}

#[test]
fn schema_mismatch_enters_recovery_in_phase0() {
    let project = simple_project("schema");
    let temp = TempDir::new().unwrap();
    let dir = project_dir(&temp);
    save_project(&dir, &project, ProjectRevision::new(1), "0.1.0").unwrap();

    let manifest_path = dir.join("manifests/current.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["schema_version"] = Value::from(SCHEMA_VERSION + 1);
    fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    assert_eq!(
        load_project(&dir).decision(),
        &LoadDecision::EnterRecovery {
            reason: RecoveryReason::SchemaMismatch {
                found: SCHEMA_VERSION + 1,
                supported: SCHEMA_VERSION,
            },
        }
    );
}

#[test]
fn schema_nine_channel_less_midi_defaults_to_channel_one_and_upgrades() {
    let project = generated_project(94, 120.0, 1.0, -3.0, 0.0, 0, 960, 0, 3_840);
    let mut json: Value = serde_json::from_slice(
        &serialize_project_json(&project, ProjectRevision::new(94), "0.1.0").unwrap(),
    )
    .unwrap();
    json["schema_version"] = Value::from(9);
    let midi = &mut json["tracks"][3]["clips"][0]["content"]["value"];
    for note in midi["notes"].as_array_mut().unwrap() {
        note.as_object_mut().unwrap().remove("channel");
    }
    midi["events"] =
        serde_json::json!([{"at":120,"kind":{"kind":"control_change","controller":1,"value":64}}]);
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    let ClipContent::Midi(midi) = &loaded.project().tracks()[3].clips()[0].content else {
        panic!("expected MIDI clip");
    };
    assert!(midi.notes.iter().all(|note| note.channel == 0));
    assert_eq!(midi.events[0].channel, 0);
    let encoded =
        serialize_project_json(loaded.project(), loaded.revision(), loaded.app_version()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&encoded).unwrap()["schema_version"],
        SCHEMA_VERSION
    );
    assert_eq!(
        deserialize_project_json(&encoded).unwrap().project(),
        loaded.project()
    );
}

#[test]
fn schema_ten_pitch_bend_range_migrates_and_roundtrips() {
    let project = simple_project("pitch bend");
    let mut json: Value = serde_json::from_slice(
        &serialize_project_json(&project, ProjectRevision::new(1), "0.1.0").unwrap(),
    )
    .unwrap();
    json["schema_version"] = Value::from(10);
    for track in json["tracks"].as_array_mut().unwrap() {
        track.as_object_mut().unwrap().remove("pitch_bend_range");
    }
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(
        loaded
            .project()
            .tracks()
            .iter()
            .all(|track| track.pitch_bend_range() == 2)
    );
    let mut upgraded: Value = serde_json::from_slice(
        &serialize_project_json(loaded.project(), loaded.revision(), loaded.app_version()).unwrap(),
    )
    .unwrap();
    upgraded["tracks"][0]["pitch_bend_range"] = Value::from(24);
    let roundtrip = deserialize_project_json(&serde_json::to_vec(&upgraded).unwrap()).unwrap();
    assert_eq!(roundtrip.project().tracks()[0].pitch_bend_range(), 24);
    upgraded["tracks"][0]["pitch_bend_range"] = Value::from(25);
    assert!(deserialize_project_json(&serde_json::to_vec(&upgraded).unwrap()).is_err());
}
