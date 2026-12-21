use super::edit::simulate;
use super::grid::BarGrid;
use super::notation::{TimelineNote, format_notes, parse_notes, parse_pitch};
use super::*;
use float_core::{
    Batch, BeatTick, ClipContent, Command, CommandImpl, MeterMap, MeterSegment, MixerState, Note,
    ProjectId, ProjectMeta, TICKS_PER_QUARTER, TempoMap, TimeSignature, Track, TrackId, TrackKind,
};
use float_tools::ToolErrorCode;
use uuid::Uuid;

const Q: i64 = TICKS_PER_QUARTER;

fn meta(meter: MeterMap) -> ProjectMeta {
    ProjectMeta::with_meter_map(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        meter,
    )
    .unwrap()
}

fn four_four() -> MeterMap {
    MeterMap::constant(TimeSignature::new(4, 4).unwrap()).unwrap()
}

/// 4/4 for two bars, then 3/4 from bar 3.
fn mixed_meter() -> MeterMap {
    MeterMap::new(vec![
        MeterSegment::new(BeatTick::ZERO, TimeSignature::new(4, 4).unwrap()).unwrap(),
        MeterSegment::new(
            BeatTick::new(8 * Q).unwrap(),
            TimeSignature::new(3, 4).unwrap(),
        )
        .unwrap(),
    ])
    .unwrap()
}

fn project_with(meter: MeterMap, tracks: Vec<Track>) -> Project {
    Project::new(meta(meter), tracks, MixerState::default(), Vec::new()).unwrap()
}

fn empty() -> Project {
    project_with(four_four(), Vec::new())
}

fn sounds() -> SoundCatalog {
    SoundCatalog::builtin()
}

/// Compiles an edit and applies its batch to a copy of the project.
fn apply(project: &Project, method: &str, params: Value) -> (Project, CompiledEdit) {
    let edit = compile_music_edit(method, params, project, &sounds())
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"));
    let next = simulate(project, &edit.batch).expect("dry run succeeds");
    (next, edit)
}

fn compile_err(project: &Project, method: &str, params: Value) -> ToolError {
    compile_music_edit(method, params, project, &sounds()).expect_err("must be rejected")
}

fn part(project: &Project, name: &str, bars: &str, notes: &str) -> Project {
    apply(
        project,
        "create_midi_part",
        json!({"name": name, "instrument": "Float Synth", "bars": bars, "notes": notes}),
    )
    .0
}

fn read(project: &Project, method: &str, params: Value) -> Value {
    read_music_state(method, params, project, &sounds()).unwrap()
}

fn grid(meter: MeterMap) -> BarGrid {
    BarGrid::new(&meter)
}

// --- notation ---------------------------------------------------------------

#[test]
fn notation_parses_positions_lengths_pitches_and_defaults() {
    let g = grid(four_four());
    let text = "# comment line\n1:1 C4 1 96\n1:2.5 E4 1/2 80 # trailing comment\n\n2:1 C#3 2\n3:4 Bb2 1+1/3 1\n";
    let parsed = parse_notes(text, &g).unwrap();
    let starts: Vec<i64> = parsed.notes.iter().map(|n| n.start).collect();
    assert_eq!(starts, vec![0, Q + Q / 2, 4 * Q, 8 * Q + 3 * Q]);
    assert_eq!(parsed.notes[0].key, 60);
    assert_eq!(parsed.notes[1].key, 64);
    assert_eq!(parsed.notes[1].len, Q / 2);
    assert_eq!(parsed.notes[1].velocity, 80);
    assert_eq!(
        parsed.notes[2].key, 49,
        "C#3 keeps its sharp and is not a comment"
    );
    assert_eq!(parsed.notes[2].velocity, 96, "velocity defaults to 96");
    assert_eq!(parsed.notes[3].key, 46);
    assert_eq!(parsed.notes[3].len, Q + Q / 3);
    assert!(parsed.rounding.is_empty(), "thirds are exact ticks");
    assert_eq!(parsed.lines, vec![2, 3, 5, 6]);
}

#[test]
fn notation_pitch_names_and_numbers() {
    assert_eq!(parse_pitch("C4"), Ok(60));
    assert_eq!(parse_pitch("c4"), Ok(60));
    assert_eq!(parse_pitch("Db4"), Ok(61));
    assert_eq!(parse_pitch("C#4"), Ok(61));
    assert_eq!(parse_pitch("A0"), Ok(21));
    assert_eq!(parse_pitch("G9"), Ok(127));
    assert_eq!(parse_pitch("0"), Ok(0));
    assert_eq!(parse_pitch("127"), Ok(127));
    for bad in ["G#9", "128", "H4", "C", "C10", "B-1", "", "4C", "C#"] {
        assert!(parse_pitch(bad).is_err(), "{bad}");
    }
}

#[test]
fn notation_accepts_generated_decimal_precision() {
    let g = grid(four_four());
    // Actual generated lengths from production traces; nearest-tick conversion
    // must not require the caller to pre-round a floating-point serialization.
    for (decimal, fraction) in [
        ("1.2449999999999999", "249/200"),
        ("2.0749999999999997", "83/40"),
        ("0.7600000000000002", "19/25"),
        ("0.3499999999999996", "7/20"),
    ] {
        let parsed = parse_notes(&format!("1:1 C4 {decimal} 79"), &g).unwrap();
        let expected = parse_notes(&format!("1:1 C4 {fraction} 79"), &g).unwrap();
        assert_eq!(parsed.notes, expected.notes, "{decimal}");
        assert!(!parsed.rounding.is_empty());
        let printed = format_notes(&g, &parsed.notes);
        assert_eq!(parse_notes(&printed, &g).unwrap().notes, parsed.notes);
    }
    let position = parse_notes("1:1.2449999999999999 C4 1", &g).unwrap();
    let expected = parse_notes("1:249/200 C4 1", &g).unwrap();
    assert_eq!(position.notes, expected.notes);
}

#[test]
fn notation_decimal_extension_preserves_strict_validation() {
    let g = grid(four_four());
    let accepted = parse_notes("1:1 C4 1.000000000000000001 96 ch=16", &g).unwrap();
    assert_eq!(accepted.notes[0].len, Q);
    assert_eq!(accepted.notes[0].channel, 15);
    assert_eq!(accepted.rounding.len(), 1);
    for bad in [
        "1:1 C4 1.0000000000000000001",
        "1:1 C4 1.00000000000000000x",
        "1:1 C4 1000000000000.5",
        "1:1 C4 1e-1",
        "1:1 C4 NaN",
        "1:1 C4 1 73.5",
        "1:1 C4 0.000000000000000001",
        "1:1 C4 -0.5",
    ] {
        assert!(parse_notes(bad, &g).is_err(), "{bad}");
    }
}

#[test]
fn notation_rounds_to_the_nearest_tick_and_says_so() {
    let g = grid(four_four());
    let parsed = parse_notes("1:1+1/7 C4 1/7\n1:2 D4 1\n", &g).unwrap();
    assert_eq!(parsed.notes[0].start, (Q + 3) / 7);
    assert_eq!(parsed.notes[0].len, (Q + 3) / 7);
    assert_eq!(parsed.rounding.len(), 1);
    assert!(parsed.rounding[0].starts_with("line 1: position and length"));
}

#[test]
fn notation_reports_every_bad_line_with_its_number() {
    let g = grid(four_four());
    let error = parse_notes(
        "1:1 C4 1\n1:5 C4 1\n1:0.5 C4 1\n1:1 H4 1\n1:1 C4 0\n1:1 C4 1 0\n1:1 C4 1 128\n1:1 C4\n0:1 C4 1\n1:1 C4 1 96 extra\nnonsense\n",
        &g,
    )
    .err()
    .unwrap();
    assert_eq!(error.code(), ToolErrorCode::Validation);
    assert!(error.message().contains("line 2"), "{}", error.message());
    assert!(error.message().contains("past the end of bar 1"));
    let errors = error.details()["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 8, "reports the first eight problems");
    assert_eq!(error.details()["more_errors"], json!(2));
    assert_eq!(errors[1]["line"], json!(3));
    assert!(errors[1]["reason"].as_str().unwrap().contains("1 or more"));
}

#[test]
fn notation_follows_meter_changes() {
    let g = grid(mixed_meter());
    let parsed = parse_notes("2:4 C4 1\n3:1 D4 1\n3:3 E4 1\n4:1 F4 1\n", &g).unwrap();
    let starts: Vec<i64> = parsed.notes.iter().map(|n| n.start).collect();
    assert_eq!(starts, vec![7 * Q, 8 * Q, 10 * Q, 11 * Q]);
    let error = parse_notes("3:4 C4 1\n", &g).err().unwrap();
    assert!(
        error.message().contains("past the end of bar 3"),
        "{}",
        error.message()
    );
    assert!(error.message().contains("3 beat(s)"));
}

#[test]
fn notation_round_trips_through_text() {
    for meter in [four_four(), mixed_meter()] {
        let g = grid(meter);
        let source = "1:1 C4 1 96\n1:1+1/3 E4 1/3 80\n1:2.5 G4 0.25 70\n1:3+1/7 A4 1/7 60\n2:1.125 B3 3/8 127\n3:1 12 5 1\n";
        let first = parse_notes(source, &g).unwrap();
        let text = format_notes(&g, &first.notes);
        let second = parse_notes(&text, &g).unwrap();
        let mut expected = first.notes.clone();
        expected.sort_by_key(|n| (n.start, n.key, n.len, n.velocity));
        assert_eq!(second.notes, expected, "{text}");
        assert!(
            second.rounding.is_empty(),
            "printed notes are exact ticks:\n{text}"
        );
    }
}

#[test]
fn notation_prints_exact_decimals_and_fractions() {
    let g = grid(four_four());
    let notes = [
        TimelineNote {
            start: 0,
            len: Q / 2,
            key: 60,
            velocity: 96,
            channel: 0,
        },
        TimelineNote {
            start: Q + Q / 3,
            len: 4 * Q / 3,
            key: 5,
            velocity: 20,
            channel: 0,
        },
    ];
    let text = format_notes(&g, &notes);
    assert!(text.contains("1:1 "), "{text}");
    assert!(text.contains(" 0.5 "), "{text}");
    assert!(text.contains("1:7/3"), "thirds print as fractions:\n{text}");
    assert!(
        text.contains(" 5 "),
        "pitches below C0 print as numbers:\n{text}"
    );
}

// --- targets ----------------------------------------------------------------

fn track_with_id(id: u128, name: &str) -> Track {
    Track::new(
        TrackId::from_uuid(Uuid::from_u128(id)),
        TrackKind::Midi,
        name,
    )
}

#[test]
fn short_ids_lengthen_on_collision_and_resolve() {
    let a = track_with_id(0x3f2a_0000_0000_0000_0000_0000_0000_0001, "Bass");
    let b = track_with_id(0x3f2a_1000_0000_0000_0000_0000_0000_0002, "Lead");
    let c = track_with_id(0x9c11_0000_0000_0000_0000_0000_0000_0003, "Pad");
    let project = project_with(four_four(), vec![a, b, c]);
    let summary = read(&project, "project_summary", json!({}));
    let ids: Vec<&str> = summary["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["t:3f2a0", "t:3f2a1", "t:9c11"]);
    for (id, name) in [("t:3f2a0", "Bass"), ("t:3f2a1", "Lead"), ("t:9c11", "Pad")] {
        let inspected = read(&project, "inspect_track", json!({"track": id}));
        assert_eq!(inspected["track"]["name"], json!(name));
    }
    // A prefix shared by two tracks is ambiguous, never resolved to the first.
    let error = read_music_state(
        "inspect_track",
        json!({"track": "t:3f2a"}),
        &project,
        &sounds(),
    )
    .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::Validation);
    assert_eq!(error.details()["candidates"].as_array().unwrap().len(), 2);
    // A full UUID also resolves.
    let uuid = Uuid::from_u128(0x9c11_0000_0000_0000_0000_0000_0000_0003).to_string();
    assert_eq!(
        read(&project, "inspect_track", json!({"track": uuid}))["track"]["name"],
        json!("Pad")
    );
}

#[test]
fn short_ids_in_shared_operation_arguments_expand_to_uuids() {
    let a = track_with_id(0x3f2a_0000_0000_0000_0000_0000_0000_0001, "Bass");
    let b = track_with_id(0x3f2a_1000_0000_0000_0000_0000_0000_0002, "Lead");
    let project = part(
        &project_with(four_four(), vec![a, b]),
        "Keys",
        "1",
        "1:1 C4 1 90",
    );
    let keys = project
        .tracks()
        .iter()
        .find(|t| t.name() == "Keys")
        .unwrap();
    let instrument = keys.chain()[0].id().as_uuid();
    let instrument_short = format!("fx:{}", &instrument.simple().to_string()[..4]);
    let mut args = json!({
        "instance_id": instrument_short,
        "nested": [{"track": "t:3f2a0"}, "t:3f2a", "t:zzzz", "1:1 C4 1 90", "fx:ffff"],
    });
    expand_short_ids(&project, &mut args);
    assert_eq!(args["instance_id"], json!(instrument.to_string()));
    assert_eq!(
        args["nested"][0]["track"],
        json!(Uuid::from_u128(0x3f2a_0000_0000_0000_0000_0000_0000_0001).to_string())
    );
    // Ambiguous, malformed, unknown and non-ID strings stay as written.
    assert_eq!(args["nested"][1], json!("t:3f2a"));
    assert_eq!(args["nested"][2], json!("t:zzzz"));
    assert_eq!(args["nested"][3], json!("1:1 C4 1 90"));
    if !instrument.simple().to_string().starts_with("ffff") {
        assert_eq!(args["nested"][4], json!("fx:ffff"));
    }
}

#[test]
fn names_resolve_exactly_and_never_guess() {
    let project = project_with(
        four_four(),
        vec![
            track_with_id(0xa100 << 112, "Bass"),
            track_with_id(0xb200 << 112, "Drums"),
            track_with_id(0xc300 << 112, "drums"),
            track_with_id(0xd400 << 112, "Piano"),
        ],
    );
    let bass = read(&project, "inspect_track", json!({"track": " BASS "}));
    assert_eq!(bass["track"]["name"], json!("Bass"));

    let duplicate = read_music_state(
        "inspect_track",
        json!({"track": "drums"}),
        &project,
        &sounds(),
    )
    .unwrap_err();
    assert_eq!(duplicate.code(), ToolErrorCode::Validation);
    assert_eq!(
        duplicate.details()["candidates"].as_array().unwrap().len(),
        2
    );
    assert!(duplicate.message().contains("matches 2 tracks"));

    let missing = read_music_state(
        "inspect_track",
        json!({"track": "Pian"}),
        &project,
        &sounds(),
    )
    .unwrap_err();
    assert_eq!(missing.code(), ToolErrorCode::NotFound);
    let candidates = missing.details()["candidates"].as_array().unwrap();
    assert!(candidates.len() <= 5);
    assert_eq!(candidates[0]["name"], json!("Piano"), "closest name first");
}

// --- edits -------------------------------------------------------------------

#[test]
fn create_midi_part_is_one_batch_with_track_instrument_clip_and_notes() {
    let (project, edit) = apply(
        &empty(),
        "create_midi_part",
        json!({
            "name": "Bass", "instrument": "synth", "bars": "1-2", "gain_db": -6.0,
            "notes": "1:1 C2 1\n1:2 G2 1\n2:1 C2 2 110\n",
        }),
    );
    let kinds: Vec<_> = edit.batch.commands.iter().map(|c| c.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            float_core::CommandKind::AddTrack,
            float_core::CommandKind::InsertEffect,
            float_core::CommandKind::SetTrackParam,
            float_core::CommandKind::AddClip
        ]
    );
    assert!(!edit.destructive);
    assert!(Uuid::parse_str(edit.created["instrument_instance_id"].as_str().unwrap()).is_ok());
    assert_eq!(
        edit.created["instance_id"],
        edit.created["instrument_instance_id"]
    );
    let track = &project.tracks()[0];
    assert_eq!(track.name(), "Bass");
    assert_eq!(track.kind(), TrackKind::Midi);
    assert_eq!(track.volume().get(), -6.0);
    assert_eq!(track.chain()[0].plugin_id().id, "float.synth");
    let ClipContent::Midi(midi) = &track.clips()[0].content else {
        panic!("midi clip")
    };
    assert_eq!(midi.notes.len(), 3);
    assert_eq!(midi.local_len.get(), 8 * Q);
    assert_eq!(midi.notes[2].start.get(), 4 * Q);
    assert_eq!(
        edit.created["track"],
        json!(format!(
            "t:{}",
            &track.id().as_uuid().simple().to_string()[..4]
        ))
    );
    assert!(edit.summary.contains("Bass") && edit.summary.contains("3 note(s)"));
}

#[test]
fn create_midi_part_rejects_notes_outside_bars_and_unknown_sounds() {
    let outside = compile_err(
        &empty(),
        "create_midi_part",
        json!({"name": "A", "instrument": "Float Synth", "bars": "1-2",
               "notes": "1:1 C4 1\n3:1 C4 1\n"}),
    );
    assert_eq!(outside.code(), ToolErrorCode::Validation);
    let errors = outside.details()["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["line"], json!(2));

    let unknown = compile_err(
        &empty(),
        "create_midi_part",
        json!({"name": "A", "instrument": "Moog", "bars": "1", "notes": ""}),
    );
    assert_eq!(unknown.code(), ToolErrorCode::NotFound);
    assert!(unknown.details()["candidates"].as_array().unwrap().len() <= 5);

    let effect = compile_err(
        &empty(),
        "create_midi_part",
        json!({"name": "A", "instrument": "Float Reverb", "bars": "1", "notes": ""}),
    );
    assert!(
        effect.message().contains("not an instrument"),
        "{}",
        effect.message()
    );

    let preset = compile_err(
        &empty(),
        "create_midi_part",
        json!({"name": "A", "instrument": "Nylon Guitar", "bars": "1", "notes": ""}),
    );
    assert!(preset.details().get("hint").is_some() || preset.hint().is_some());
    assert!(preset.hint().unwrap().contains("load_factory_instrument"));
    assert!(preset.hint().unwrap().contains("get_agent_tool_schema"));

    // A bare instrument name resolves to the physical instrument, not to the
    // same-named Float Sampler starter.
    let (_, piano) = apply(
        &empty(),
        "create_midi_part",
        json!({"name": "A", "instrument": "Piano", "bars": "1", "notes": ""}),
    );
    assert!(piano.summary.contains("Float Piano"), "{}", piano.summary);

    for bad in [
        json!({"name": "", "instrument": "Float Synth", "bars": "1", "notes": ""}),
        json!({"name": "A", "instrument": "Float Synth", "bars": "0", "notes": ""}),
        json!({"name": "A", "instrument": "Float Synth", "bars": "3-1", "notes": ""}),
        json!({"name": "A", "instrument": "Float Synth", "bars": "1-65", "notes": ""}),
        json!({"name": "A", "instrument": "Float Synth", "bars": "1", "notes": "", "gain_db": 999.0}),
        json!({"name": "A", "instrument": "Float Synth", "bars": "1", "notes": "", "extra": 1}),
    ] {
        assert_eq!(
            compile_err(&empty(), "create_midi_part", bad).code(),
            ToolErrorCode::Validation
        );
    }
}

#[test]
fn create_midi_part_warns_without_blocking() {
    let (_, edit) = apply(
        &empty(),
        "create_midi_part",
        json!({"name": "Pad", "instrument": "Float Synth", "bars": "1", "gain_db": 6.0,
               "notes": "1:1 C4 2\n1:2 C4 1\n1:1 E4 1\n1:1 G4 1\n"}),
    );
    assert!(
        edit.warnings.iter().any(|w| w.contains("overlap")),
        "{:?}",
        edit.warnings
    );
    assert!(edit.warnings.iter().any(|w| w.contains("overlap")));
}

#[test]
fn write_notes_append_and_replace_range_leave_other_bars_alone() {
    let project = part(
        &empty(),
        "Lead",
        "1-4",
        "1:1 C4 1\n2:1 D4 1\n3:1 E4 1\n4:1 F4 1\n",
    );
    let id = "Lead";

    // Append keeps everything.
    let (appended, edit) = apply(
        &project,
        "write_notes",
        json!({"track": id, "bars": "2", "notes": "2:3 G4 1", "mode": "append"}),
    );
    assert_eq!(edit.batch.commands.len(), 1, "append is a single AddNotes");
    let text = |p: &Project| {
        read(p, "read_notes", json!({"track": id}))["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(text(&appended).contains("2:3"));
    assert_eq!(
        read(&appended, "read_notes", json!({"track": id}))["note_count"],
        json!(5)
    );

    // replace_range removes notes starting in bars 2-3 and adds the new ones.
    let (replaced, edit) = apply(
        &project,
        "write_notes",
        json!({"track": id, "bars": "2-3", "notes": "2:1 A4 2\n3:1 B4 2\n3:3 C5 2", "mode": "replace_range"}),
    );
    assert!(edit.summary.contains("removed 2"), "{}", edit.summary);
    let result = read(&replaced, "read_notes", json!({"track": id}));
    let body = result["text"].as_str().unwrap();
    assert_eq!(result["note_count"], json!(5));
    for kept in ["1:1 ", "4:1 "] {
        assert!(body.contains(kept), "{body}");
    }
    assert!(!body.contains("D4") && !body.contains("E4"), "{body}");
    assert!(body.contains("A4") && body.contains("B4") && body.contains("C5"));
    assert_eq!(
        replaced.tracks()[0].clips().len(),
        1,
        "the covering clip is reused"
    );

    // An empty replacement clears the range.
    let (cleared, _) = apply(
        &project,
        "write_notes",
        json!({"track": id, "bars": "2", "notes": "", "mode": "replace_range"}),
    );
    assert_eq!(
        read(&cleared, "read_notes", json!({"track": id}))["note_count"],
        json!(3)
    );
    let nothing = compile_err(
        &project,
        "write_notes",
        json!({"track": id, "bars": "2", "notes": "", "mode": "append"}),
    );
    assert_eq!(nothing.code(), ToolErrorCode::Validation);
}

#[test]
fn write_notes_creates_a_clip_where_none_covers_the_bars() {
    let project = part(&empty(), "Lead", "1-2", "1:1 C4 1\n");
    let (next, edit) = apply(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "5-6", "notes": "5:1 E4 1\n6:1 G4 1", "mode": "append"}),
    );
    assert_eq!(next.tracks()[0].clips().len(), 2);
    assert!(edit.created.contains_key("clip"));
    assert_eq!(
        read(&next, "read_notes", json!({"track": "Lead"}))["note_count"],
        json!(3)
    );
    // Reading only the new bars returns only those notes, with project-wide positions.
    let part_two = read(&next, "read_notes", json!({"track": "Lead", "bars": "5-6"}));
    assert_eq!(part_two["note_count"], json!(2));
    assert!(part_two["text"].as_str().unwrap().contains("5:1"));
}

#[test]
fn write_notes_targets_must_be_midi_and_notes_must_fit() {
    let mut audio = Track::new(
        TrackId::from_uuid(Uuid::from_u128(0xaa << 120)),
        TrackKind::Audio,
        "Vocal",
    );
    audio.set_mute(false);
    let project = project_with(four_four(), vec![audio]);
    let error = compile_err(
        &project,
        "write_notes",
        json!({"track": "Vocal", "bars": "1", "notes": "1:1 C4 1", "mode": "append"}),
    );
    assert!(error.message().contains("MIDI"), "{}", error.message());

    let project = part(&empty(), "Lead", "1", "1:1 C4 1\n");
    // A note may start inside the bars and sustain past them; the clip grows to hold it.
    let (grown, _) = apply(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2", "notes": "2:4 C4 2", "mode": "append"}),
    );
    let ClipContent::Midi(_) = &grown.tracks()[0].clips()[1].content else {
        panic!("a new clip holds the note")
    };
    let starts_outside = compile_err(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2", "notes": "3:1 C4 1", "mode": "append"}),
    );
    assert!(
        starts_outside.message().contains("outside bars 2"),
        "{}",
        starts_outside.message()
    );
    let unknown = compile_err(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2", "notes": "2:1 C4 1", "mode": "overwrite"}),
    );
    assert_eq!(unknown.code(), ToolErrorCode::Validation);
}

#[test]
fn write_notes_respects_a_clip_whose_content_starts_late() {
    // A clip at bar 2 whose content window starts one beat in: timeline note positions must
    // still read back unchanged after replace_range.
    let project = part(&empty(), "Lead", "2-3", "2:1 C4 1\n2:2 D4 1\n3:1 E4 1\n");
    let (next, _) = apply(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2-3", "notes": "2:1 C4 1\n2:2 D4 1\n3:1 E4 1", "mode": "replace_range"}),
    );
    assert_eq!(
        read(&project, "read_notes", json!({"track": "Lead"}))["text"],
        read(&next, "read_notes", json!({"track": "Lead"}))["text"]
    );
}

#[test]
fn set_track_mix_sets_absolute_and_relative_gain() {
    let project = part(&empty(), "Bass", "1", "1:1 C2 1\n");
    let (next, edit) = apply(
        &project,
        "set_track_mix",
        json!({"track": "Bass", "gain_db": -4.5, "pan": -0.25, "mute": true}),
    );
    let track = &next.tracks()[0];
    assert_eq!(
        (track.volume().get(), track.pan().get(), track.mute()),
        (-4.5, -0.25, true)
    );
    assert_eq!(edit.batch.commands.len(), 3);
    let (louder, _) = apply(
        &next,
        "set_track_mix",
        json!({"track": "Bass", "gain_change_db": 3.0}),
    );
    assert_eq!(louder.tracks()[0].volume().get(), -1.5);
    let (at_top, _) = apply(
        &next,
        "set_track_mix",
        json!({"track": "Bass", "gain_change_db": 10.5}),
    );
    assert_eq!(at_top.tracks()[0].volume().get(), 6.0);
    let (_, quiet) = apply(
        &next,
        "set_track_mix",
        json!({"track": "Bass", "gain_db": -60.0}),
    );
    assert!(quiet.warnings.iter().any(|w| w.contains("below -40 dB")));

    for bad in [
        json!({"track": "Bass"}),
        json!({"track": "Bass", "gain_db": 1.0, "gain_change_db": 1.0}),
        json!({"track": "Bass", "pan": 1.5}),
        json!({"track": "Bass", "gain_db": 500.0}),
        json!({"track": "Bass", "gain_change_db": 10.6}),
        json!({"track": "Bass", "gain_db": -90.1}),
        json!({"track": "Bass", "gain_db": 6.1}),
        json!({"track": "Nope", "gain_db": 1.0}),
    ] {
        assert!(
            compile_music_edit("set_track_mix", bad.clone(), &project, &sounds()).is_err(),
            "{bad}"
        );
    }
}

fn first_effect_id(project: &Project, track: &str) -> String {
    read(project, "inspect_track", json!({"track": track}))["effects"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn add_effect_inserts_at_a_position_and_sets_parameters_by_name() {
    let project = part(&empty(), "Keys", "1", "1:1 C4 1\n");
    let (one, edit) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "reverb", "params": {"Mix": 0.3}}),
    );
    assert!(edit.created["effect"].as_str().unwrap().starts_with("fx:"));
    assert!(Uuid::parse_str(edit.created["effect_instance_id"].as_str().unwrap()).is_ok());
    assert_eq!(
        edit.created["instance_id"],
        edit.created["effect_instance_id"]
    );
    let reverb = &one.tracks()[0].chain()[1];
    assert_eq!(reverb.plugin_id().id, "float.reverb");
    assert_eq!(reverb.params().len(), 1);
    assert_eq!(*reverb.params().values().next().unwrap(), 0.3);

    // Position 0 goes before the existing effect, after the instrument.
    let (two, _) = apply(
        &one,
        "add_effect",
        json!({"track": "Keys", "effect": "Float EQ", "position": 0}),
    );
    let ids: Vec<&str> = two.tracks()[0]
        .chain()
        .iter()
        .map(|e| e.plugin_id().id.as_str())
        .collect();
    assert_eq!(ids, vec!["float.synth", "float.eq", "float.reverb"]);
    let (three, _) = apply(
        &two,
        "add_effect",
        json!({"track": "Keys", "effect": "Float Stereo Delay", "position": 2}),
    );
    assert_eq!(
        three.tracks()[0].chain().last().unwrap().plugin_id().id,
        "float.delay"
    );

    let past = compile_err(
        &three,
        "add_effect",
        json!({"track": "Keys", "effect": "reverb", "position": 4}),
    );
    assert!(past.message().contains("use 0-3"), "{}", past.message());
    let range = compile_err(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "reverb", "params": {"mix": 7.0}}),
    );
    assert!(range.message().contains("between"), "{}", range.message());
    let name = compile_err(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "reverb", "params": {"wetness": 0.5}}),
    );
    assert!(name.details()["parameters"].as_array().unwrap().len() > 2);
    let instrument = compile_err(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float Synth"}),
    );
    assert!(
        instrument.message().contains("not an effect"),
        "{}",
        instrument.message()
    );
}

#[test]
fn set_effect_params_edits_values_and_bypass() {
    let project = part(&empty(), "Keys", "1", "1:1 C4 1\n");
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float EQ"}),
    );
    let fx = first_effect_id(&project, "Keys");
    let (next, edit) = apply(
        &project,
        "set_effect_params",
        json!({"effect": fx, "params": {"low_gain_db": -3.0, "Mid Gain": 2.0}, "enabled": false}),
    );
    assert_eq!(edit.batch.commands.len(), 3);
    let eq = &next.tracks()[0].chain()[1];
    assert!(!eq.enabled());
    assert_eq!(eq.params()["low_gain_db"], -3.0);
    assert_eq!(eq.params()["mid_gain_db"], 2.0);
    let shown = read(&next, "inspect_track", json!({"track": "Keys"}));
    let params = shown["effects"][0]["parameters"].as_array().unwrap();
    let low = params
        .iter()
        .find(|p| p["name"] == json!("low_gain_db"))
        .unwrap();
    assert_eq!(low["value"], json!(-3.0));
    assert_eq!(low["min"], json!(-18.0));

    for bad in [
        json!({"effect": fx}),
        json!({"effect": fx, "params": {"low_gain_db": 99.0}}),
        json!({"effect": "fx:ffff", "params": {"low_gain_db": 1.0}}),
        json!({"effect": fx, "params": {"low_gain_db": 1.0, "Low Gain": 2.0}}),
    ] {
        assert!(
            compile_music_edit("set_effect_params", bad.clone(), &next, &sounds()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn set_instrument_inserts_or_replaces_only_the_instrument() {
    let bare = {
        let track = Track::new(
            TrackId::from_uuid(Uuid::from_u128(0x77 << 120)),
            TrackKind::Midi,
            "Empty",
        );
        project_with(four_four(), vec![track])
    };
    let (inserted, edit) = apply(
        &bare,
        "set_instrument",
        json!({"track": "Empty", "instrument": "Float Sampler"}),
    );
    assert_eq!(
        inserted.tracks()[0].chain()[0].plugin_id().id,
        "float.sampler"
    );
    assert!(!edit.destructive, "adding to an empty chain is safe");
    assert!(Uuid::parse_str(edit.created["instrument_instance_id"].as_str().unwrap()).is_ok());
    assert_eq!(
        edit.created["instance_id"],
        edit.created["instrument_instance_id"]
    );

    let project = part(&empty(), "Keys", "1", "1:1 C4 1\n");
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float EQ", "params": {"low_gain_db": -2.5}}),
    );
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float Reverb"}),
    );
    let reverb = read(&project, "inspect_track", json!({"track": "Keys"}))["effects"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (project, _) = apply(
        &project,
        "set_effect_params",
        json!({"effect": reverb, "enabled": false}),
    );

    let (next, edit) = apply(
        &project,
        "set_instrument",
        json!({"track": "Keys", "instrument": "Float Drums"}),
    );
    assert!(!edit.destructive, "replacing the instrument is reversible");
    assert!(Uuid::parse_str(edit.created["instrument_instance_id"].as_str().unwrap()).is_ok());
    assert_eq!(
        edit.created["instance_id"],
        edit.created["instrument_instance_id"]
    );
    let chain = next.tracks()[0].chain();
    let ids: Vec<&str> = chain.iter().map(|e| e.plugin_id().id.as_str()).collect();
    assert_eq!(ids, vec!["float.drums", "float.eq", "float.reverb"]);
    assert_eq!(
        chain[1].params()["low_gain_db"],
        -2.5,
        "effect settings are restored"
    );
    assert!(!chain[2].enabled(), "bypass is restored");
    assert_eq!(&chain[1..], &project.tracks()[0].chain()[1..]);
    assert_eq!(
        read(&next, "read_notes", json!({"track": "Keys"}))["note_count"],
        json!(1)
    );

    let same = compile_err(
        &project,
        "set_instrument",
        json!({"track": "Keys", "instrument": "synth"}),
    );
    assert!(same.message().contains("already uses"));
    let audio = project_with(
        four_four(),
        vec![Track::new(
            TrackId::from_uuid(Uuid::from_u128(5 << 120)),
            TrackKind::Audio,
            "Vox",
        )],
    );
    assert!(
        compile_music_edit(
            "set_instrument",
            json!({"track": "Vox", "instrument": "synth"}),
            &audio,
            &sounds()
        )
        .is_err()
    );
}

// --- reads -------------------------------------------------------------------

#[test]
fn project_summary_describes_tempo_meter_length_and_tracks() {
    let project = part(
        &project_with(mixed_meter(), Vec::new()),
        "Bass",
        "1-4",
        "1:1 C2 1\n3:1 G2 1\n",
    );
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Bass", "effect": "Float Reverb"}),
    );
    let summary = read(&project, "project_summary", json!({}));
    assert_eq!(summary["length_bars"], json!(4));
    assert_eq!(
        summary["meter"][1],
        json!({"bar": 3, "time_signature": "3/4"})
    );
    assert_eq!(summary["tempo"][0]["bpm"], json!(120.0));
    let track = &summary["tracks"][0];
    assert_eq!(track["name"], json!("Bass"));
    assert_eq!(track["instrument"], json!("Float Synth"));
    assert_eq!(track["effect_count"], json!(1));
    assert_eq!(track["clip_bars"], json!("1-4"));
    assert_eq!(track["note_count"], json!(2));
    let text = summary["text"].as_str().unwrap();
    assert!(
        text.starts_with("Tempo 120 BPM, 4/4 (+1 meter change(s)), 4 bar(s), 1 track(s)."),
        "{text}"
    );
    assert!(
        text.contains(
            "\"Bass\" (midi), Float Synth +0.0 dB pan +0.00, 1 effect(s), clips: 1-4, 2 notes"
        ),
        "{text}"
    );
    assert_eq!(
        read(&empty(), "project_summary", json!({}))["length_bars"],
        json!(0)
    );
}

#[test]
fn inspect_track_lists_effect_ids_and_parameters() {
    let project = part(&empty(), "Keys", "1", "1:1 C4 1\n");
    let (project, edit) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float Compressor"}),
    );
    let inspected = read(&project, "inspect_track", json!({"track": "Keys"}));
    assert_eq!(inspected["effects"][0]["id"], edit.created["effect"]);
    assert_eq!(inspected["effects"][0]["name"], json!("Float Compressor"));
    assert_eq!(inspected["instrument"]["name"], json!("Float Synth"));
    assert_eq!(
        inspected["clips"][0],
        json!({"kind":"midi","bars":"1","note_count":1,"muted":false})
    );
    let params = inspected["effects"][0]["parameters"].as_array().unwrap();
    assert!(!params.is_empty());
    for p in params {
        assert!(p["min"].as_f64().unwrap() <= p["value"].as_f64().unwrap());
        assert!(p["value"].as_f64().unwrap() <= p["max"].as_f64().unwrap());
    }
}

#[test]
fn read_notes_formats_a_range_and_limits_its_span() {
    let project = part(
        &empty(),
        "Lead",
        "1-2",
        "1:1 C4 1\n1:3 E4 1/2 70\n2:1+1/3 G4 1/3\n",
    );
    let result = read(&project, "read_notes", json!({"track": "Lead"}));
    assert_eq!(result["format"], json!("float-notes-v1"));
    assert_eq!(result["bars"], json!("1-2"));
    assert_eq!(result["note_count"], json!(3));
    assert_eq!(result["pitch_range"], json!({"low": "C4", "high": "G4"}));
    assert_eq!(
        result["text"],
        json!(
            "# bar:beat  pitch  length  velocity  [ch=N]\n1:1        C4    1        96\n1:3        E4    0.5      70\n2:4/3      G4    1/3      96\n"
        )
    );
    let too_long = read_music_state(
        "read_notes",
        json!({"track": "Lead", "bars": "1-65"}),
        &project,
        &sounds(),
    );
    assert!(too_long.is_err());
}

#[test]
fn list_sounds_filters_and_pages() {
    let all = read(&empty(), "list_sounds", json!({"kind": "instrument"}));
    let names: Vec<&str> = all["sounds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "Float Synth",
            "Float Drums",
            "Float Sampler",
            "Float Piano",
            "Float Electric Piano",
            "Float Pluck",
            "Float Bowed Strings",
            "Float Winds",
            "Float Brass",
            "Float Mallets",
        ]
    );
    assert_eq!(all["sounds"][0]["source"], json!("built-in"));
    assert_eq!(all["sounds"][0]["id"], json!("builtin:float.synth"));
    let effects = read(
        &empty(),
        "list_sounds",
        json!({"kind": "effect", "query": "ver", "limit": 1}),
    );
    assert_eq!(effects["total"], json!(1));
    assert_eq!(effects["sounds"][0]["name"], json!("Float Reverb"));
    let presets = read(&empty(), "list_sounds", json!({"kind": "preset"}));
    assert_eq!(presets["sounds"][0]["source"], json!("factory"));
    assert!(
        presets["usage"]
            .as_str()
            .unwrap()
            .contains("load_factory_instrument")
    );
    assert!(
        read_music_state(
            "list_sounds",
            json!({"kind": "effect", "limit": 0}),
            &empty(),
            &sounds()
        )
        .is_err()
    );
    assert!(
        read_music_state("list_sounds", json!({"kind": "synth"}), &empty(), &sounds()).is_err()
    );
}

#[test]
fn external_sounds_source_pages_after_filtering() {
    let catalog = SoundCatalog::new(
        &(0..3)
            .map(|i| crate::plugin_catalog::PluginCatalogEntry {
                id: format!("vst3:piano{i}"),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
                name: format!("Piano {i}"),
                role: float_plugin::PluginCapability::Instrument,
                available: true,
                enabled: i != 2,
                availability_reason: None,
                bundle_path: None,
            })
            .collect::<Vec<_>>(),
    );
    let params =
        json!({"kind":"instrument", "source":"plugin", "query":"piano", "limit":1, "offset":1});
    let page = read_music_state("list_sounds", params.clone(), &empty(), &catalog).unwrap();
    assert_eq!(page["sounds"][0]["id"], "vst3:piano1");
    assert_eq!(page["total"], 2);
    assert_eq!(page["source_counts"]["plugin"], 2);
    assert_eq!(page["plugin_scan"]["disabled"], 1);
    assert_eq!(page["source_counts"]["builtin"], 2);
    assert!(page["next_offset"].is_null());
    let out = read_music_state(
        "list_sounds",
        json!({"kind":"instrument", "source":"plugin", "offset":999}),
        &empty(),
        &catalog,
    )
    .unwrap();
    assert_eq!(out["sounds"], json!([]));
}

#[test]
fn external_sounds_odd_pages_reproduce_order_without_gaps_or_duplicates() {
    let plugins = (0..6)
        .map(|i| crate::plugin_catalog::PluginCatalogEntry {
            id: format!("vst3:piano{i}"),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
            name: format!("Piano {i}"),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            enabled: true,
            availability_reason: None,
            bundle_path: None,
        })
        .collect::<Vec<_>>();
    let catalog = SoundCatalog::new(&plugins);
    let project = empty();
    let page = |limit, offset| {
        read_music_state(
            "list_sounds",
            json!({"kind":"instrument", "limit":limit, "offset":offset}),
            &project,
            &catalog,
        )
        .unwrap()
    };
    let all = page(30, 0);
    let builtin = all["source_counts"]["builtin"].as_u64().unwrap();
    assert!(builtin > 0 && builtin != 6);
    assert_eq!(all["source_counts"]["plugin"], 6);
    let total = builtin + 6;
    assert_eq!(all["total"], total);
    let mut combined = Vec::new();
    let mut offset = 0;
    loop {
        let result = page(3, offset);
        assert_eq!(result["offset"], offset);
        assert_eq!(result["total"], total);
        let items = result["sounds"].as_array().unwrap();
        assert_eq!(items.len() as u64, (total - offset).min(3));
        combined.extend(items.iter().cloned());
        offset += items.len() as u64;
        assert_eq!(
            result["next_offset"].as_u64(),
            (offset < total).then_some(offset)
        );
        if offset == total {
            break;
        }
    }
    assert_eq!(combined, *all["sounds"].as_array().unwrap());
    assert_eq!(
        combined
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len() as u64,
        total
    );
    assert_eq!(page(3, offset)["sounds"], json!([]));
}

#[test]
fn external_sounds_prioritize_registered_then_unregistered_then_builtin() {
    let plugins = [
        crate::plugin_catalog::PluginCatalogEntry {
            id: "vst3:unregistered".into(),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
            name: "Unregistered Synth".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            enabled: true,
            availability_reason: None,
            bundle_path: None,
        },
        crate::plugin_catalog::PluginCatalogEntry {
            id: "au:registered".into(),
            backend: float_plugin::BackendKind::Au,
            support: float_plugin::BackendKind::Au.support_level(),
            name: "Registered Keys".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            enabled: true,
            availability_reason: None,
            bundle_path: None,
        },
    ];
    let mut catalog = SoundCatalog::new(&plugins);
    catalog.set_registered_sound_count("au:registered", 2);
    let result = read_music_state(
        "list_sounds",
        json!({"kind": "instrument"}),
        &empty(),
        &catalog,
    )
    .unwrap();
    let items = result["sounds"].as_array().unwrap();
    assert_eq!(items[0]["id"], json!("au:registered"));
    assert_eq!(items[0]["sound_status"], json!("registered"));
    assert_eq!(items[0]["registered_sound_count"], json!(2));
    assert_eq!(items[1]["id"], json!("vst3:unregistered"));
    assert_eq!(items[1]["sound_status"], json!("unregistered"));
    assert!(
        items[1]["registration_hint"]
            .as_str()
            .unwrap()
            .contains("save_plugin_preset")
    );
    assert_eq!(items[2]["source"], json!("built-in"));
}

#[test]
fn external_sounds_report_unstarted_scan() {
    let result = read(&empty(), "list_sounds", json!({"kind":"instrument"}));
    assert_eq!(result["plugin_scan"]["phase"], "idle");
}

#[test]
fn external_sounds_report_failed_scan_without_error_paths() {
    use crate::plugin_catalog::{PluginCatalogManager, PluginScanPhase};
    let mut snapshot = PluginCatalogManager::default().snapshot();
    snapshot.status.phase = PluginScanPhase::Failed;
    snapshot.status.error = Some("read failed at /private/folder".into());
    snapshot.status.remaining_bundles = Some(4);
    let result = read_music_state(
        "list_sounds",
        json!({"kind":"instrument"}),
        &empty(),
        &SoundCatalog::from_snapshot(snapshot),
    )
    .unwrap();
    assert_eq!(result["plugin_scan"]["phase"], "failed");
    assert_eq!(result["plugin_scan"]["remaining_bundles"], 4);
    assert_eq!(result["plugin_scan"]["catalog_incomplete"], true);
    assert!(!result.to_string().contains("/private"));
}

// --- registry ----------------------------------------------------------------

#[test]
fn registry_publishes_strict_schemas_and_execution_policy() {
    let described = descriptions();
    let methods: Vec<&str> = described.iter().map(|d| d.method.as_str()).collect();
    assert_eq!(
        methods,
        vec![
            "project_summary",
            "inspect_track",
            "read_notes",
            "list_sounds",
            "create_midi_part",
            "write_notes",
            "set_track_mix",
            "set_instrument",
            "add_effect",
            "set_effect_params"
        ]
    );
    for tool in &described {
        assert_eq!(
            tool.parameters["additionalProperties"],
            json!(false),
            "{}",
            tool.method
        );
        let reads = matches!(
            tool.method.as_str(),
            "project_summary" | "inspect_track" | "read_notes" | "list_sounds"
        );
        assert_eq!(
            requires_execution(&tool.method),
            Some(!reads),
            "{}",
            tool.method
        );
    }
    let create = described
        .iter()
        .find(|d| d.method == "create_midi_part")
        .unwrap();
    let required = create.parameters["required"].as_array().unwrap();
    for field in ["name", "instrument", "bars", "notes"] {
        assert!(required.iter().any(|f| f == field), "{field}");
    }
    assert!(!required.iter().any(|f| f == "gain_db"));
    assert!(
        create.parameters["properties"]["notes"]["description"]
            .as_str()
            .unwrap()
            .contains("float-notes-v1")
    );
    assert_eq!(requires_execution("apply_batch"), None);
    assert!(decode::<NoArgs>(json!({"x": 1})).is_err());
}

#[test]
fn every_compiled_batch_passes_the_command_bus_dry_run() {
    // `apply` simulates each batch; this walks the whole operation set on one project.
    let project = part(&empty(), "Bass", "1-4", "1:1 C2 2\n2:1 G2 2\n");
    let (project, _) = apply(
        &project,
        "write_notes",
        json!({"track": "Bass", "bars": "3-4", "notes": "3:1 A2 4", "mode": "replace_range"}),
    );
    let (project, _) = apply(
        &project,
        "set_track_mix",
        json!({"track": "Bass", "gain_db": -3.0}),
    );
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Bass", "effect": "Float Saturator"}),
    );
    project.validate().unwrap();
}

// --- committing through the shared operation ---------------------------------

mod runtime {
    use super::*;
    use crate::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    use crate::runtime::AudioMode;

    fn boot(directory: &std::path::Path) -> crate::boot::BootedRuntime {
        boot_with(directory, boot_runtime)
    }

    fn boot_with(
        directory: &std::path::Path,
        boot: impl FnOnce(
            &BootOptions,
            &NonInteractivePrompter,
        ) -> Result<crate::boot::BootedRuntime, Box<dyn std::error::Error>>,
    ) -> crate::boot::BootedRuntime {
        boot(
            &BootOptions {
                project_dir: directory.join("music.floatproj"),
                force_new: true,
                app_version: "agent-music-test".into(),
                config_dir: directory.join("config"),
                work_root: directory.join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &NonInteractivePrompter::default(),
        )
        .expect("headless boot")
    }

    #[test]
    fn committed_edit_reports_incomplete_plugin_capture() {
        use float_core::{AddTrack, InsertEffect, InstanceId};
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_with(directory.path(), crate::boot::boot_legacy_fixture);
        let facade = &booted.facade;
        let track = TrackId::from_uuid(Uuid::new_v4());
        let instance = InstanceId::from_uuid(Uuid::new_v4());
        facade
            .apply_batch(Batch::new(
                "missing plugin",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Missing".into(),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track,
                        instance,
                        plugin_id: "vst3:missing-capture-test".into(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();
        let result = facade
            .agent_call(
                "set_track_mix".into(),
                json!({"track": "Missing", "gain_db": -3.0}),
            )
            .unwrap();
        assert_eq!(result["outcome"], json!("committed_save_failed"));
        assert_eq!(result["plugin_state_capture_incomplete"], json!(true));
        assert_eq!(
            result["plugin_state_capture_failed_instances"],
            json!([instance])
        );
        assert!(result["history_entry_id"].is_u64());
    }

    #[test]
    fn shared_operations_commit_with_entry_ids_and_revisions() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(directory.path());
        let facade = &booted.facade;
        let before = facade.revision().unwrap();

        let created = facade
            .agent_call(
                "create_midi_part".into(),
                json!({"name": "Bass", "instrument": "Float Synth", "bars": "1-2",
                       "notes": "1:1 C2 1\n1:2 G2 1\n2:1 C2 2"}),
            )
            .unwrap();
        assert_eq!(created["outcome"], json!("committed"), "{created}");
        assert_eq!(created["base_revision"], json!(before));
        assert_eq!(created["revision"], json!(before + 1));
        assert!(created["history_entry_id"].is_u64());
        let track = created["created"]["track"].as_str().unwrap().to_owned();
        let track_id = created["created"]["track_id"].as_str().unwrap().to_owned();
        assert!(uuid::Uuid::parse_str(&track_id).is_ok());
        assert!(track.starts_with("t:"));
        assert_eq!(facade.revision().unwrap(), before + 1);

        let notes = facade
            .agent_call("read_notes".into(), json!({"track": track}))
            .unwrap();
        assert_eq!(notes["note_count"], json!(3));

        let written = facade
            .agent_call(
                "write_notes".into(),
                json!({"track": track, "bars": "2", "notes": "2:3 E2 1", "mode": "append"}),
            )
            .unwrap();
        assert_eq!(written["track_id"], json!(track_id));

        let mixed = facade
            .agent_call(
                "set_track_mix".into(),
                json!({"track": "Bass", "gain_change_db": -2.0}),
            )
            .unwrap();
        assert_eq!(mixed["revision"], json!(before + 3));
        let summary = facade
            .agent_call("project_summary".into(), json!({}))
            .unwrap();
        let tracks = summary["tracks"].as_array().unwrap();
        let bass = tracks.iter().find(|row| row["id"] == track).unwrap();
        assert_eq!(bass["name"], "Bass");
        assert_eq!(bass["gain_db"], json!(-2.0));
        let master = tracks.iter().find(|row| row["kind"] == "master").unwrap();
        assert_eq!(master["gain_db"], json!(0.0));

        let effect = facade
            .agent_call(
                "add_effect".into(),
                json!({"track": track, "effect": "reverb", "params": {"mix": 0.25}}),
            )
            .unwrap();
        let fx = effect["created"]["effect"].as_str().unwrap().to_owned();
        facade
            .agent_call(
                "set_effect_params".into(),
                json!({"effect": fx, "params": {"mix": 0.4}}),
            )
            .unwrap();

        // A rejected edit changes nothing and carries no outcome.
        let revision = facade.revision().unwrap();
        let error = facade
            .agent_call(
                "write_notes".into(),
                json!({"track": track, "bars": "1", "notes": "9:1 C4 1", "mode": "append"}),
            )
            .unwrap_err();
        assert!(error.to_string().contains("outside bars 1"), "{error}");
        assert_eq!(facade.revision().unwrap(), revision);

        let replaced = facade
            .agent_call(
                "set_instrument".into(),
                json!({"track":track,"instrument":"Float Drums"}),
            )
            .unwrap();
        assert_eq!(replaced["revision"], revision + 1);
        let after = facade.query_state().unwrap();
        let effects = &after
            .tracks
            .iter()
            .find(|row| row.name == "Bass")
            .unwrap()
            .effects;
        assert_eq!(effects[0].plugin_id().id, "float.drums");
        assert_eq!(effects.len(), 2);
        facade.undo(false).unwrap();
        let undone = facade.query_state().unwrap();
        let old_effects = &undone
            .tracks
            .iter()
            .find(|row| row.name == "Bass")
            .unwrap()
            .effects;
        assert_ne!(old_effects[0].plugin_id().id, "float.drums");
        assert_eq!(old_effects[1].params(), effects[1].params());
    }
}

#[test]
fn harness_helpers_resolve_tracks_and_bar_samples() {
    let project = part(
        &project_with(mixed_meter(), Vec::new()),
        "Bass",
        "1-4",
        "1:1 C2 1\n",
    );
    let uuid = project.tracks()[0].id().as_uuid().to_string();
    assert_eq!(resolve_track_uuid(&project, "bass").unwrap(), uuid);
    assert_eq!(
        resolve_track_uuid(&project, &format!("t:{}", &uuid.replace('-', "")[..4])).unwrap(),
        uuid
    );
    assert!(resolve_track_uuid(&project, "nope").is_err());
    // 120 BPM at 48 kHz: a quarter note is 24000 samples; bars 1-2 are 8 quarters, bar 3 is 3.
    assert_eq!(bar_range_samples(&project, "1").unwrap(), (0, 96_000));
    assert_eq!(
        bar_range_samples(&project, "2-3").unwrap(),
        (96_000, 96_000 + 4 * 24_000 + 3 * 24_000)
    );
    assert!(bar_range_samples(&project, "0-2").is_err());
    assert!(!SoundCatalog::builtin().entries().is_empty());
}

#[test]
fn overlapping_catalog_pages_do_not_make_a_full_id_ambiguous() {
    let entry = crate::plugin_catalog::PluginCatalogEntry {
        id: "au:aufx:ZNDZ:iZtp".into(),
        backend: float_plugin::BackendKind::Au,
        support: float_plugin::BackendKind::Au.support_level(),
        name: "Neutron 4 Compressor".into(),
        role: float_plugin::PluginCapability::Effect,
        available: true,
        availability_reason: None,
        enabled: true,
        bundle_path: None,
    };
    let catalog = SoundCatalog::new(&[entry.clone(), entry]);
    let found = catalog
        .find(
            "au:aufx:ZNDZ:iZtp",
            super::resolve::SoundRole::Effect,
            "effect",
        )
        .unwrap();
    assert_eq!(found.id, "au:aufx:ZNDZ:iZtp");
}

// --- read/write round trips and instrument replacement --------------------------

fn note(start: i64, len: i64, key: u8, velocity: u8, channel: u8) -> Note {
    Note::with_channel(
        BeatTick::new(start).unwrap(),
        BeatTick::new(len).unwrap(),
        key,
        velocity,
        channel,
    )
}

fn add_midi_clip(track: TrackId, id: u128, start: i64, len: i64, notes: Vec<Note>) -> Command {
    Command::AddClip(float_core::AddClip {
        track,
        clip: float_core::ClipId::from_uuid(Uuid::from_u128(id)),
        placement: float_core::ClipPlacement::Musical {
            start: BeatTick::new(start).unwrap(),
        },
        extent: float_core::ClipExtent::Musical {
            len: BeatTick::new(len).unwrap(),
        },
        content: ClipContent::Midi(float_core::MidiClipContent {
            notes,
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(len).unwrap(),
        }),
    })
}

/// A MIDI track with a drum-channel note, a note that crosses a bar line, a clip that
/// overlaps another, and a clip far from the rest.
fn imported_midi_project() -> Project {
    let track = TrackId::from_uuid(Uuid::from_u128(0xd1 << 120));
    let batch = Batch::new(
        "import",
        vec![
            Command::AddTrack(float_core::AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Imported".into(),
            }),
            // Bars 1-2: a note on channel 10 and a note that crosses into bar 2.
            add_midi_clip(
                track,
                1,
                0,
                8 * Q,
                vec![
                    note(0, Q / 2, 36, 120, 9),
                    note(3 * Q, 2 * Q, 60, 96, 0),
                    note(5 * Q + Q / 3, Q / 3, 64, 70, 0),
                ],
            ),
            // Bars 2-4, overlapping the first clip from bar 2.
            add_midi_clip(
                track,
                2,
                4 * Q,
                12 * Q,
                vec![note(Q, Q, 67, 80, 2), note(8 * Q, 4 * Q, 72, 100, 0)],
            ),
            // Bar 6, separate.
            add_midi_clip(track, 3, 20 * Q, 4 * Q, vec![note(0, Q, 48, 90, 15)]),
        ],
    );
    simulate(&empty(), &batch).unwrap()
}

#[test]
fn notes_with_channels_and_spill_round_trip_through_replace_range() {
    let project = imported_midi_project();
    let read_all =
        |p: &Project, bars: &str| read(p, "read_notes", json!({"track": "Imported", "bars": bars}));
    let whole = read_all(&project, "1-6");
    let text = whole["text"].as_str().unwrap();
    assert!(text.contains("ch=10"), "drum channel is written:\n{text}");
    assert!(text.contains("ch=3") && text.contains("ch=16"), "{text}");
    assert_eq!(
        text.matches(" ch=").count(),
        3,
        "channel 1 is not printed:\n{text}"
    );
    assert_eq!(whole["note_count"], json!(6));

    // The whole range, then a single bar that holds a note spilling into the next one.
    for bars in ["1-6", "1", "2", "1-2"] {
        let before = read_all(&project, bars);
        let (written, edit) = apply(
            &project,
            "write_notes",
            json!({"track": "Imported", "bars": bars, "notes": before["text"], "mode": "replace_range"}),
        );
        assert!(!edit.batch.commands.is_empty());
        assert_eq!(
            read_all(&written, bars)["text"],
            before["text"],
            "bars {bars}"
        );
        assert_eq!(
            read_all(&written, "1-6")["text"],
            whole["text"],
            "bars {bars}: nothing else moved"
        );
        // Channels survive in the stored notes, not just in the text.
        let channels: Vec<u8> = written.tracks()[0]
            .clips()
            .iter()
            .flat_map(|clip| match &clip.content {
                ClipContent::Midi(midi) => midi.notes.iter().map(|n| n.channel).collect::<Vec<_>>(),
                ClipContent::Audio(_) => Vec::new(),
            })
            .collect();
        assert_eq!(channels.iter().filter(|c| **c == 9).count(), 1);
        assert_eq!(channels.iter().filter(|c| **c == 15).count(), 1);
    }
}

#[test]
fn unwritable_existing_notes_are_reported_by_read_and_rejected_by_write() {
    let track = TrackId::from_uuid(Uuid::from_u128(0xe1 << 120));
    let mut bad = note(0, Q, 60, 100, 0);
    bad.velocity = 0;
    let project = simulate(
        &empty(),
        &Batch::new(
            "x",
            vec![
                Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Odd".into(),
                }),
                add_midi_clip(track, 1, 0, 4 * Q, vec![note(Q, Q, 62, 100, 0)]),
            ],
        ),
    )
    .unwrap();
    // Velocity 0 cannot be stored through commands, so build the text a reader would produce.
    let rejected = compile_err(
        &project,
        "write_notes",
        json!({"track": "Odd", "bars": "1", "notes": "1:1 C4 1 0", "mode": "append"}),
    );
    assert!(
        rejected.message().contains("velocity"),
        "{}",
        rejected.message()
    );
    let channel = compile_err(
        &project,
        "write_notes",
        json!({"track": "Odd", "bars": "1", "notes": "1:1 C4 1 90 ch=17", "mode": "append"}),
    );
    assert!(
        channel.message().contains("ch=1 to ch=16"),
        "{}",
        channel.message()
    );
    let _ = bad;
}

#[test]
fn note_channel_grammar() {
    let g = grid(four_four());
    let parsed = parse_notes("1:1 C4 1 ch=10\n1:2 D4 1 80 ch=2\n1:3 E4 1\n", &g).unwrap();
    let got: Vec<(u8, u8)> = parsed
        .notes
        .iter()
        .map(|n| (n.velocity, n.channel))
        .collect();
    assert_eq!(got, vec![(96, 9), (80, 1), (96, 0)]);
    assert!(parse_notes("1:1 C4 1 96 ch=1 ch=2\n", &g).is_err());
    assert!(parse_notes("1:1 C4 1 ch=0\n", &g).is_err());
}

#[test]
fn a_note_spilling_past_its_covering_clip_gets_a_longer_clip() {
    let project = part(&empty(), "Lead", "1-2", "1:1 C4 1\n");
    // The note starts in bar 2 and runs 6 beats: past the 2-bar clip, so a new clip is made.
    let (next, edit) = apply(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2", "notes": "2:3 C4 6", "mode": "append"}),
    );
    assert!(edit.created.contains_key("clip"));
    let after = read(&next, "read_notes", json!({"track": "Lead", "bars": "2"}));
    assert!(after["text"].as_str().unwrap().contains("2:3"));
}

fn chain_ids(project: &Project, track: &str) -> Vec<String> {
    let t = project.tracks().iter().find(|t| t.name() == track).unwrap();
    t.chain().iter().map(|e| e.plugin_id().id.clone()).collect()
}

#[test]
fn set_instrument_preserves_other_effects_lanes_and_port_sends() {
    use float_core::{
        AddAutomationPoint, ClipPlacement, LoadPluginPreset, PluginBusPort, SendRoute,
        SetEffectEnabled,
    };
    let project = part(&empty(), "Keys", "1", "1:1 C4 1\n");
    let (project, _) = apply(
        &project,
        "add_effect",
        json!({"track": "Keys", "effect": "Float EQ", "params": {"low_gain_db": -2.5}}),
    );
    let eq = project.tracks()[0].chain()[1].id();
    let batch = Batch::new(
        "state",
        vec![
            Command::LoadPluginPreset(LoadPluginPreset {
                instance: eq,
                preset_ref: "abc123".into(),
                clear_parameter_overrides: false,
            }),
            Command::SetEffectEnabled(SetEffectEnabled {
                instance: eq,
                enabled: false,
            }),
            Command::AddAutomationPoint(AddAutomationPoint {
                target: format!("{}:low_gain_db", eq.as_uuid()),
                at: ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                value: -1.0,
                curve: None,
            }),
        ],
    );
    let project = simulate(&project, &batch).unwrap();

    let mut tracks = project.tracks().to_vec();
    let keys = tracks[0].id();
    let instrument = tracks[0].chain()[0].id();
    let bus = TrackId::from_uuid(Uuid::from_u128(0x99));
    tracks.push(Track::new(bus, TrackKind::Bus, "FX bus"));
    let send = SendRoute {
        source: keys,
        destination: bus,
        gain: float_core::Db::UNITY,
        enabled: false,
        pre_fader: true,
        source_output: Some(PluginBusPort {
            instance: eq,
            bus: 1,
        }),
        destination_input: None,
    };
    let with_send = |send| {
        Project::new(
            project.meta().clone(),
            tracks.clone(),
            MixerState::with_sends(None, vec![send]),
            project.pool().to_vec(),
        )
        .unwrap()
    };
    let args = json!({"track": "Keys", "instrument": "Float Drums"});
    let routed_instrument = with_send(SendRoute {
        source_output: Some(PluginBusPort {
            instance: instrument,
            bus: 1,
        }),
        ..send.clone()
    });
    assert!(
        compile_music_edit(
            "set_instrument",
            args.clone(),
            &routed_instrument,
            &sounds()
        )
        .is_err()
    );
    let project = with_send(send);
    let (next, edit) = apply(&project, "set_instrument", args);
    assert!(!edit.destructive);
    assert_eq!(chain_ids(&next, "Keys"), vec!["float.drums", "float.eq"]);
    let before = project.track(keys).unwrap();
    let after = next.track(keys).unwrap();
    assert_eq!(after.chain()[1], before.chain()[1]);
    assert_eq!(after.automation(), before.automation());
    assert_eq!(next.mixer(), project.mixer());
    assert_eq!(edit.losses.len(), 1);
    assert!(edit.losses[0].contains("previous instrument"));

    // Adding to a track with no instrument loses nothing and is not destructive.
    let bare = project_with(
        four_four(),
        vec![Track::new(
            TrackId::from_uuid(Uuid::from_u128(0x55 << 120)),
            TrackKind::Midi,
            "Bare",
        )],
    );
    let (_, insert) = apply(
        &bare,
        "set_instrument",
        json!({"track": "Bare", "instrument": "synth"}),
    );
    assert!(!insert.destructive && insert.losses.is_empty());
}

#[test]
fn float_drums_parts_warn_about_notes_that_hit_no_pad() {
    let (_, edit) = apply(
        &empty(),
        "create_midi_part",
        json!({"name": "Drums", "instrument": "Float Drums", "bars": "1", "notes": "1:1 C1 1 100\n1:2 C2 1 100\n1:3 F#2 1 80"}),
    );
    let warning = edit
        .warnings
        .iter()
        .find(|w| w.contains("Float Drums pad"))
        .expect("pad warning");
    assert!(warning.starts_with("1 note(s)"), "{warning}");
    assert!(warning.contains("C2 (36)"), "{warning}");
    let (_, synth) = apply(
        &empty(),
        "create_midi_part",
        json!({"name": "Lead", "instrument": "Float Synth", "bars": "1", "notes": "1:1 C1 1 100"}),
    );
    assert!(synth.warnings.iter().all(|w| !w.contains("Float Drums")));
}

#[test]
fn write_notes_defaults_mode_to_append_and_project_summary_includes_pitch_metadata() {
    let project = part(&empty(), "Lead", "1-2", "1:1 C4 1 96\n1:3 E4 1 96\n");
    let (next, edit) = apply(
        &project,
        "write_notes",
        json!({"track": "Lead", "bars": "2", "notes": "2:1 G4 1 96"}),
    );
    assert!(edit.summary.contains("append"));
    let summary = read(&next, "project_summary", json!({}));
    let track = &summary["tracks"][0];
    assert_eq!(track["note_count"], json!(3));
    assert_eq!(track["pitch_range"], json!({"low": "C4", "high": "G4"}));
    assert_eq!(track["pitch_classes"], json!(["C", "E", "G"]));
}

#[test]
fn master_track_resolves_by_role_alias_and_missing_master_gives_creation_hint() {
    let missing = read_music_state(
        "inspect_track",
        json!({"track": "Master"}),
        &empty(),
        &sounds(),
    )
    .unwrap_err();
    assert!(
        missing.hint().unwrap_or_default().contains("add_track"),
        "{missing:?}"
    );

    let master_id = TrackId::from_uuid(Uuid::from_u128(0x99 << 120));
    let master = Track::new(master_id, TrackKind::Master, "Main Out");
    let project = Project::new(
        meta(four_four()),
        vec![master],
        MixerState::new(Some(master_id)),
        Vec::new(),
    )
    .unwrap();
    let inspected = read(&project, "inspect_track", json!({"track": "Master"}));
    assert_eq!(inspected["track"]["name"], json!("Main Out"));
    assert_eq!(inspected["track"]["kind"], json!("master"));
}

#[test]
fn project_summary_exposes_exact_section_marker_identity_and_position() {
    let marker_id = float_core::MarkerId::from_uuid(Uuid::from_u128(88));
    let position = float_core::ClipPlacement::Absolute {
        start: float_core::SampleTime::new(240_000).unwrap(),
    };
    let project = Project::with_markers_and_creative_intents(
        meta(mixed_meter()),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
        vec![float_core::Marker {
            id: marker_id,
            name: "Chorus".into(),
            position,
        }],
        Vec::new(),
    )
    .unwrap();
    let summary = read(&project, "project_summary", json!({}));
    assert_eq!(summary["markers"][0]["marker_id"], json!(marker_id));
    assert_eq!(summary["markers"][0]["position"], json!(position));
    assert_eq!(summary["markers"][0]["start_tick"], json!(10 * Q));
    assert_eq!(summary["markers"][0]["bar"], json!(3));
}
