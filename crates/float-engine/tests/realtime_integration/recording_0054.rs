//! Task 0054 recording acceptance tests using deterministic synthetic inputs.

use std::collections::HashMap;

use float_core::{
    Actor, ApplyContext, BeatTick, ClipContent, ClipExtent, ClipPlacement, CommandBus,
    CommandPolicy, MidiEventKind, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta,
    TimeSignature, Timestamp, Track, TrackId, TrackKind,
};
use float_engine::{
    AudioInputAdapter, AudioRecordingCommit, AudioRecordingWriter, BackendEvent, EngineService,
    InputStreamRequest, MidiInputEvent, NullBackend, RecordingStatus, count_in_samples,
    recorded_midi_content,
};
use float_media::MediaImportService;
use tempfile::tempdir;
use uuid::Uuid;

const RATE: u32 = 48_000;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn project() -> Project {
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(1)),
            RATE,
            float_core::TempoMap::constant(RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::new(TrackId::from_uuid(id(10)), TrackKind::Audio, "Voice"),
            Track::new(TrackId::from_uuid(id(11)), TrackKind::Midi, "Keys"),
        ],
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
    )
    .with_confirmation(true)
}

#[test]
fn synthetic_audio_arm_record_stop_commit_and_undo_is_sample_exact() {
    let directory = tempdir().unwrap();
    let temporary = directory.path().join("capture.tmp.wav");
    let frames = 1_024_usize;
    let signal: Vec<f32> = (0..frames)
        .map(|frame| (std::f32::consts::TAU * 1_000.0 * frame as f32 / RATE as f32).sin() * 0.5)
        .collect();
    let (sink, mut disk_writer) = AudioRecordingWriter::create(&temporary, RATE, 1, 2_048).unwrap();
    let mut input = NullBackend::new()
        .open_input(
            InputStreamRequest {
                device_id: Some("null-synthetic".into()),
                sample_rate: RATE,
                channels: 1,
                block_size: 128,
            },
            sink.into_callback(),
        )
        .unwrap();
    for block in signal.as_chunks::<128>().0 {
        input.inject(block).unwrap();
        disk_writer.drain().unwrap();
    }
    let recorded = disk_writer.finish().unwrap();
    assert_eq!(recorded.frames, frames as u64);
    assert_eq!(recorded.dropped_samples, 0);

    let mut service = EngineService::new(CommandBus::new(project()), HashMap::new(), 16).unwrap();
    let start = 12_345;
    service
        .commit_recorded_audio(
            &MediaImportService::new(directory.path(), RATE),
            &recorded,
            AudioRecordingCommit {
                track: TrackId::from_uuid(id(10)),
                start_sample: start,
                media_id: float_core::MediaId::from_uuid(id(20)),
                clip_id: float_core::ClipId::from_uuid(id(21)),
                take_number: 1,
            },
            context(1),
        )
        .unwrap();
    let snapshot = service.snapshot();
    let clip = &snapshot.project().tracks()[0].clips()[0];
    assert_eq!(
        clip.placement,
        ClipPlacement::Absolute {
            start: float_core::SampleTime::new(start as i64).unwrap()
        }
    );
    assert_eq!(clip.extent, ClipExtent::Samples { len: frames as i64 });
    assert_eq!(snapshot.history().last().unwrap().label(), "Record Audio 1");
    let rendered = service
        .render_current(start, start + frames as u64)
        .unwrap();
    for (frame, expected) in signal.iter().enumerate() {
        assert!((rendered.samples[frame * 2] - expected).abs() < 1.0e-6);
        assert!((rendered.samples[frame * 2 + 1] - expected).abs() < 1.0e-6);
    }
    service
        .undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
            true,
        )
        .unwrap();
    assert!(service.snapshot().project().tracks()[0].clips().is_empty());
    service.shutdown().unwrap();
}

#[test]
fn audio_input_callback_allocates_nothing_and_reports_overflow() {
    let directory = tempdir().unwrap();
    let (mut sink, mut writer) =
        AudioRecordingWriter::create(directory.path().join("small.wav"), RATE, 1, 8).unwrap();
    let input = [0.25_f32; 32];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| sink.push(&input));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        writer.poll_events(),
        vec![BackendEvent::InputOverflow {
            dropped_samples: 24
        }]
    );
    let _ = writer.finish().unwrap();
}

#[test]
fn stereo_overflow_preserves_frame_alignment_and_timeline_with_silence() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("stereo-overflow.wav");
    let (mut sink, writer) = AudioRecordingWriter::create(&path, RATE, 2, 4).unwrap();
    sink.push(&[1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0]);
    let recorded = writer.finish().unwrap();
    assert_eq!(recorded.frames, 4);
    assert_eq!(recorded.dropped_samples, 4);
    let samples: Vec<f32> = hound::WavReader::open(recorded.path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect();
    assert_eq!(samples, [1.0, -1.0, 2.0, -2.0, 0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn audio_count_in_gate_discards_an_exact_sample_prefix() {
    let directory = tempdir().unwrap();
    let (sink, mut writer) =
        AudioRecordingWriter::create(directory.path().join("gate.wav"), RATE, 1, 16).unwrap();
    let mut callback = sink.into_gated_callback(4);
    callback(&[1.0, 2.0, 3.0]);
    callback(&[4.0, 0.25, 0.5, 0.75]);
    writer.drain().unwrap();
    let recorded = writer.finish().unwrap();
    assert_eq!(recorded.frames, 3);
    let samples: Vec<f32> = hound::WavReader::open(recorded.path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect();
    assert_eq!(samples, [0.25, 0.5, 0.75]);
}

#[test]
fn midi_timestamps_create_exact_notes_and_one_undoable_clip() {
    let mut service = EngineService::new(CommandBus::new(project()), HashMap::new(), 16).unwrap();
    let events = [
        MidiInputEvent {
            sample_offset: 12_000,
            status: 0x90,
            data1: 60,
            data2: 100,
        },
        MidiInputEvent {
            sample_offset: 36_000,
            status: 0x80,
            data1: 60,
            data2: 0,
        },
        MidiInputEvent {
            sample_offset: 48_000,
            status: 0x90,
            data1: 64,
            data2: 90,
        },
        MidiInputEvent {
            sample_offset: 60_000,
            status: 0x90,
            data1: 64,
            data2: 0,
        },
    ];
    let (placement, content) = recorded_midi_content(
        &events,
        24_000,
        72_000,
        service.project().meta().tempo_map(),
    )
    .unwrap();
    assert_eq!(placement, BeatTick::new(960_000).unwrap());
    assert_eq!(content.notes[0].start, BeatTick::new(480_000).unwrap());
    assert_eq!(content.notes[0].len, BeatTick::new(960_000).unwrap());
    assert_eq!(content.notes[1].start, BeatTick::new(1_920_000).unwrap());
    assert_eq!(content.notes[1].len, BeatTick::new(480_000).unwrap());
    service
        .commit_recorded_midi(
            TrackId::from_uuid(id(11)),
            float_core::ClipId::from_uuid(id(30)),
            placement,
            content,
            1,
            context(2),
        )
        .unwrap();
    let snapshot = service.snapshot();
    let clip = &snapshot.project().tracks()[1].clips()[0];
    assert!(matches!(&clip.content, ClipContent::Midi(midi) if midi.notes.len() == 2));
    assert_eq!(snapshot.history().last().unwrap().label(), "Record MIDI 1");
    service
        .undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
            true,
        )
        .unwrap();
    assert!(service.snapshot().project().tracks()[1].clips().is_empty());
    service.shutdown().unwrap();
}

#[test]
fn midi_recording_keeps_controllers_expression_and_overlapping_same_key_notes() {
    let events = [
        MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 60,
            data2: 100,
        },
        MidiInputEvent {
            sample_offset: 100,
            status: 0x90,
            data1: 60,
            data2: 90,
        },
        MidiInputEvent {
            sample_offset: 200,
            status: 0xb0,
            data1: 64,
            data2: 127,
        },
        MidiInputEvent {
            sample_offset: 300,
            status: 0xe0,
            data1: 0,
            data2: 64,
        },
        MidiInputEvent {
            sample_offset: 400,
            status: 0xd0,
            data1: 80,
            data2: 0,
        },
        MidiInputEvent {
            sample_offset: 500,
            status: 0x80,
            data1: 60,
            data2: 0,
        },
        MidiInputEvent {
            sample_offset: 600,
            status: 0x80,
            data1: 60,
            data2: 0,
        },
    ];
    let (_, content) =
        recorded_midi_content(&events, 0, 700, project().meta().tempo_map()).unwrap();
    assert_eq!(content.notes.len(), 2);
    assert!(content.notes[0].start < content.notes[1].start);
    assert_eq!(content.events.len(), 3);
    assert!(matches!(
        content.events[0].kind,
        MidiEventKind::ControlChange {
            controller: 64,
            value: 127
        }
    ));
    assert!(matches!(
        content.events[1].kind,
        MidiEventKind::PitchBend { value: 8_192 }
    ));
    assert!(matches!(
        content.events[2].kind,
        MidiEventKind::ChannelPressure { value: 80 }
    ));

    let other_channel = [MidiInputEvent {
        sample_offset: 0,
        status: 0x91,
        data1: 60,
        data2: 100,
    }];
    let (_, content) =
        recorded_midi_content(&other_channel, 0, 1, project().meta().tempo_map()).unwrap();
    assert_eq!(content.notes[0].channel, 1);
}

#[test]
fn count_in_uses_project_meter_and_tempo_without_moving_clip_start() {
    let project = project();
    assert_eq!(
        count_in_samples(project.meta().tempo_map(), 4, 4, 1),
        96_000
    );
    assert_eq!(
        count_in_samples(project.meta().tempo_map(), 4, 4, 2),
        192_000
    );
    assert_eq!(RecordingStatus::default().count_in_bars, 0);
}

#[test]
fn recording_preserves_channels_and_program_changes() {
    let events = [
        MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 60,
            data2: 90,
        },
        MidiInputEvent {
            sample_offset: 0,
            status: 0x9f,
            data1: 60,
            data2: 100,
        },
        MidiInputEvent {
            sample_offset: 10,
            status: 0xcf,
            data1: 42,
            data2: 0,
        },
        MidiInputEvent {
            sample_offset: 20,
            status: 0xbf,
            data1: 1,
            data2: 70,
        },
        MidiInputEvent {
            sample_offset: 100,
            status: 0x80,
            data1: 60,
            data2: 0,
        },
        MidiInputEvent {
            sample_offset: 200,
            status: 0x8f,
            data1: 60,
            data2: 0,
        },
    ];
    let (_, content) =
        recorded_midi_content(&events, 0, 250, project().meta().tempo_map()).unwrap();
    assert_eq!(content.notes.len(), 2);
    let first = content.notes.iter().find(|n| n.channel == 0).unwrap();
    let last = content.notes.iter().find(|n| n.channel == 15).unwrap();
    assert!(first.len < last.len);
    assert_eq!(last.velocity, 100);
    assert_eq!(content.events[0].channel, 15);
    assert!(matches!(
        content.events[0].kind,
        MidiEventKind::ProgramChange { program: 42 }
    ));
    assert_eq!(content.events[1].channel, 15);
}
