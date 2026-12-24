//! Headless end-to-end recording coverage using synthetic inputs.

use std::path::Path;
use std::time::Duration;

use float_core::{
    AddTrack, Batch, ClipId, Command, DurationValue, SetEffectParam, SplitClip, TrackId, TrackKind,
};
use float_desktop::AudioMode;
use float_desktop::boot::{
    BackupPolicy, BootOptions, BootedRuntime, NonInteractivePrompter, UncleanShutdownPolicy,
    boot_runtime,
};
use float_engine::InjectedMidiEvent;
use float_tools::SampleRange;

fn boot(project: &Path, config: &Path) -> BootedRuntime {
    boot_runtime(
        &BootOptions {
            project_dir: project.to_path_buf(),
            force_new: true,
            app_version: "recording-injection-test".to_owned(),
            config_dir: config.to_path_buf(),
            work_root: config.join("work"),
            audio: AudioMode::Null,
            plugin_catalog: None,
        },
        &NonInteractivePrompter {
            on_unclean: UncleanShutdownPolicy::Discard,
            on_backup: BackupPolicy::Abort,
        },
    )
    .unwrap()
}

fn add_track(facade: &float_desktop::DesktopFacade, kind: TrackKind) -> TrackId {
    let id = TrackId::from_uuid(uuid::Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "test recording track",
            vec![Command::AddTrack(AddTrack {
                id,
                kind,
                name: "Record".to_owned(),
            })],
        ))
        .unwrap();
    id
}

fn sine(path: &Path) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in (0..4_800).map(|index| (index as f32 * 0.1).sin() * 0.5) {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn failed_count_in_recording_restores_transport_and_releases_reservation() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("failed-count-in.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Audio);
    facade
        .transport_control(float_desktop::TransportAction::Seek { sample: 200_000 })
        .unwrap();
    let before = facade.query_state().unwrap().transport;
    facade
        .arm_recording(
            Some(track),
            Some(format!(
                "file:{}",
                directory.path().join("missing.wav").display()
            )),
            1,
        )
        .unwrap();
    assert!(facade.start_recording().is_err());
    let after = facade.query_state().unwrap();
    assert!(!after.recording.recording);
    assert!(!after.transport.playing);
    assert_eq!(after.transport.position_sample, before.position_sample);
    assert_eq!(after.transport.metronome_enabled, before.metronome_enabled);
    facade
        .arm_recording(
            Some(track),
            Some(format!(
                "file:{}",
                directory.path().join("missing.wav").display()
            )),
            0,
        )
        .unwrap();
    // A second failure must be the missing input, not a leaked recording reservation.
    let error = facade.start_recording().unwrap_err().to_string();
    assert!(!error.contains("plug-in state is being saved"), "{error}");
    runtime.close_session().unwrap();
}

#[test]
fn file_input_records_an_audible_clip_without_hardware() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("sine.wav");
    sine(&input);
    let BootedRuntime {
        runtime, facade, ..
    } = boot(&directory.path().join("audio.floatproj"), directory.path());
    let track = add_track(&facade, TrackKind::Audio);
    facade
        .arm_recording(Some(track), Some(format!("file:{}", input.display())), 0)
        .unwrap();
    facade.start_recording().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(
        state
            .tracks
            .iter()
            .find(|item| item.track_id == track)
            .unwrap()
            .clips
            .len(),
        1
    );
    let preview = facade
        .render_preview(SampleRange {
            start_sample: 0,
            end_sample: 4_800,
        })
        .unwrap();
    assert!(preview.audio.iter().any(|sample| sample.abs() > 0.01));
    runtime.close_session().unwrap();
}

#[test]
fn audio_overdub_plays_backing_and_commits_the_live_waveform() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.wav");
    sine(&input);
    let original = std::fs::read(&input).unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("overdub.floatproj"),
        directory.path(),
    );
    let backing = add_track(&facade, TrackKind::Audio);
    let overdub = add_track(&facade, TrackKind::Audio);
    let range = || SampleRange {
        start_sample: 0,
        end_sample: 4_800,
    };
    let start = |track| {
        facade
            .transport_control(float_desktop::TransportAction::Seek { sample: 0 })
            .unwrap();
        facade
            .arm_recording(Some(track), Some(format!("file:{}", input.display())), 0)
            .unwrap();
        facade.start_recording().unwrap();
    };
    start(backing);
    std::thread::sleep(Duration::from_millis(300));
    facade.stop_recording().unwrap();
    let before = facade.render_preview(range()).unwrap();
    let tap = runtime
        .service()
        .output_tap()
        .start_capture(directory.path().join("backing.wav"), 48_000)
        .unwrap();
    facade
        .transport_control(float_desktop::TransportAction::SetLoop {
            enabled: true,
            start_sample: 0,
            end_sample: 1_024,
        })
        .unwrap();
    start(overdub);
    let ticket = facade.transport_register("plugin-editor-overdub").unwrap();
    let space = || facade.transport_toggle("plugin-editor-overdub", &format!("{ticket}:1"));
    assert!(space().unwrap().playing);
    assert!(
        facade
            .transport_control(float_desktop::TransportAction::Stop)
            .is_err()
    );
    assert!(
        facade
            .transport_control(float_desktop::TransportAction::Seek { sample: 0 })
            .is_err()
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let live = loop {
        let state = facade.query_state().unwrap();
        assert!(state.transport.playing);
        if state.recording.preview_frames >= 4_800 && state.transport.position_sample > 4_800 {
            break state;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no input or output progress"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(live.recording.preview_start_sample, Some(0));
    assert!(live.recording.preview_peaks.iter().any(|v| *v > 0.45));
    assert_eq!(live.recording.dropped_samples, 0);
    let heard = tap.stop().unwrap();
    assert_eq!(heard.dropped_samples, 0);
    assert!(
        heard.peak > 0.01,
        "expected audible accompaniment during capture"
    );
    facade.stop_recording().unwrap();
    let after = facade.query_state().unwrap();
    assert!(!after.transport.playing && !after.recording.recording);
    assert!(after.transport.loop_enabled);
    // A retried Space from another window must not start playback after stop.
    space().unwrap();
    assert!(!facade.query_state().unwrap().transport.playing);
    assert!(after.recording.preview_peaks.is_empty());
    for track in [backing, overdub] {
        assert_eq!(
            after
                .tracks
                .iter()
                .find(|t| t.track_id == track)
                .unwrap()
                .clips
                .len(),
            1
        );
    }
    let mixed = facade.render_preview(range()).unwrap();
    let peak = |samples: &[f32]| samples.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    assert!(peak(&before.audio) > 0.01);
    assert!(peak(&mixed.audio) > peak(&before.audio) * 1.5);
    assert_eq!(std::fs::read(input).unwrap(), original);
    runtime.close_session().unwrap();
}

#[test]
fn recorded_audio_split_and_recording_undo_redo() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("sine.wav");
    sine(&input);
    let BootedRuntime {
        runtime, facade, ..
    } = boot(&directory.path().join("edit.floatproj"), directory.path());
    let track = add_track(&facade, TrackKind::Audio);
    facade
        .arm_recording(Some(track), Some(format!("file:{}", input.display())), 0)
        .unwrap();
    facade.start_recording().unwrap();
    // The split below needs more than 2,400 recorded frames, however busy the machine is.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while facade.query_state().unwrap().recording.preview_frames < 4_800 {
        assert!(std::time::Instant::now() < deadline, "no input progress");
        std::thread::sleep(Duration::from_millis(10));
    }
    facade.stop_recording().unwrap();
    let clip_ids = || {
        let state = facade.query_state().unwrap();
        let recorded = state
            .tracks
            .iter()
            .find(|item| item.track_id == track)
            .unwrap();
        assert_eq!(recorded.kind, TrackKind::Audio);
        recorded
            .clips
            .iter()
            .map(|clip| clip.clip_id)
            .collect::<Vec<_>>()
    };
    let recorded = clip_ids();
    assert_eq!(recorded.len(), 1);
    let clip = recorded[0];
    let right = ClipId::from_uuid(uuid::Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "split recording",
            vec![Command::SplitClip(SplitClip {
                clip,
                right_clip: right,
                at: DurationValue::Samples(2_400),
            })],
        ))
        .unwrap();
    assert_eq!(clip_ids(), vec![clip, right]);
    facade.undo(false).unwrap();
    assert_eq!(clip_ids(), vec![clip]);
    facade.undo(true).unwrap();
    assert!(clip_ids().is_empty());
    facade.redo(true).unwrap();
    assert_eq!(clip_ids(), vec![clip]);
    facade.redo(false).unwrap();
    assert_eq!(clip_ids(), vec![clip, right]);
    runtime.close_session().unwrap();
}

#[test]
fn finalized_audio_take_survives_a_failed_track_commit_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("retry-sine.wav");
    sine(&input);
    let BootedRuntime {
        runtime, facade, ..
    } = boot(&directory.path().join("retry.floatproj"), directory.path());
    let track = add_track(&facade, TrackKind::Audio);
    facade
        .arm_recording(Some(track), Some(format!("file:{}", input.display())), 0)
        .unwrap();
    facade.start_recording().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    facade.undo(true).unwrap();

    assert!(facade.stop_recording().is_err());
    assert!(!facade.query_state().unwrap().recording.recording);
    facade.redo(true).unwrap();
    facade.stop_recording().unwrap();

    let state = facade.query_state().unwrap();
    assert_eq!(
        state
            .tracks
            .iter()
            .find(|item| item.track_id == track)
            .unwrap()
            .clips
            .len(),
        1
    );
    runtime.close_session().unwrap();
}

#[test]
fn stopped_transport_held_midi_note_lasts_until_capture_stop() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-held.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .transport_control(float_desktop::TransportAction::Seek { sample: 200_000 })
        .unwrap();
    let before = facade.query_state().unwrap();
    assert!(!before.transport.playing);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![InjectedMidiEvent::note_on(0, 60, 100, 0.0)])
        .unwrap();
    // No state polling: neither retention nor capture duration may depend on it.
    std::thread::sleep(Duration::from_millis(150));
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    assert!(!state.transport.playing);
    assert_eq!(state.transport.position_sample, 200_000);
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            let min_len = float_core::BeatTick::new(
                (0.150 * before.tempo_bpm * float_core::TICKS_PER_QUARTER as f64 / 60.0).floor()
                    as i64,
            )
            .unwrap();
            assert!(
                content.notes[0].len >= min_len,
                "held note was truncated: {:?}",
                content.notes[0]
            );
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn playing_transport_preserves_explicit_injected_note_times() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-playing.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .transport_control(float_desktop::TransportAction::Seek { sample: 200_000 })
        .unwrap();
    facade
        .transport_control(float_desktop::TransportAction::Play)
        .unwrap();
    let before = facade.query_state().unwrap();
    assert!(before.transport.playing);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 250.0),
            InjectedMidiEvent::note_off(0, 60, 350.0),
        ])
        .unwrap();
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    assert!(state.transport.playing);
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    let tempo = float_core::TempoMap::constant(before.sample_rate, before.tempo_bpm).unwrap();
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            assert_eq!(
                content.notes[0].start,
                tempo.sample_to_beat(
                    float_core::SampleTime::new(i64::from(before.sample_rate) / 4).unwrap()
                )
            );
            assert_eq!(
                content.notes[0].len,
                tempo.sample_to_beat(
                    float_core::SampleTime::new(i64::from(before.sample_rate) / 10).unwrap()
                )
            );
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn count_in_does_not_extend_a_held_injected_note_by_the_preroll() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-count-in-held.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .transport_control(float_desktop::TransportAction::Seek { sample: 200_000 })
        .unwrap();
    let before = facade.query_state().unwrap();
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 1)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![InjectedMidiEvent::note_on(0, 60, 100, 0.0)])
        .unwrap();
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            let one_frame = float_core::TempoMap::constant(before.sample_rate, before.tempo_bpm)
                .unwrap()
                .sample_to_beat(float_core::SampleTime::new(1).unwrap());
            assert_eq!(content.notes[0].len, one_frame);
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn midi_injection_records_notes_without_hardware() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(&directory.path().join("midi.floatproj"), directory.path());
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 0.0),
            InjectedMidiEvent::note_off(0, 60, 100.0),
        ])
        .unwrap();
    // A later stop must not stretch an explicitly released injected note.
    std::thread::sleep(Duration::from_millis(150));
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    assert_eq!(state.history[0].source, float_core::ActionSource::Midi);
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            let expected_len = float_core::BeatTick::new(
                (0.100 * state.tempo_bpm * float_core::TICKS_PER_QUARTER as f64 / 60.0).round()
                    as i64,
            )
            .unwrap();
            assert_eq!(content.notes[0].len, expected_len);
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn count_in_keeps_take_relative_injected_note_and_requested_clip_placement() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-count-in.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    let requested_start = 200_000_u64;
    facade
        .transport_control(float_desktop::TransportAction::Seek {
            sample: requested_start,
        })
        .unwrap();
    let before = facade.query_state().unwrap();
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 1)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 0.0),
            InjectedMidiEvent::note_off(0, 60, 100.0),
        ])
        .unwrap();
    facade.stop_recording().unwrap();

    let state = facade.query_state().unwrap();
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    let expected_start = float_core::BeatTick::new(
        (requested_start as f64 * before.tempo_bpm * float_core::TICKS_PER_QUARTER as f64
            / (f64::from(before.sample_rate) * 60.0))
            .round() as i64,
    )
    .unwrap();
    assert_eq!(
        clip.placement,
        float_core::ClipPlacement::Musical {
            start: expected_start
        },
        "count-in must not move the clip to the preroll position"
    );
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            assert_eq!(content.notes[0].start, float_core::BeatTick::ZERO);
            assert_eq!(content.notes[0].key, 60);
            assert_eq!(
                content.notes[0].len,
                float_core::TempoMap::constant(before.sample_rate, before.tempo_bpm)
                    .unwrap()
                    .sample_to_beat(
                        float_core::SampleTime::new(i64::from(before.sample_rate) / 10).unwrap()
                    ),
                "count-in must not change explicit take-relative note duration"
            );
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn count_in_retains_leading_injected_midi_offset_in_the_take() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory
            .path()
            .join("midi-count-in-leading-offset.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 1)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 1_000.0),
            InjectedMidiEvent::note_off(0, 60, 1_100.0),
        ])
        .unwrap();
    facade.stop_recording().unwrap();

    let state = facade.query_state().unwrap();
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    match &clip.content {
        float_core::ClipContent::Midi(content) => {
            assert_eq!(content.notes.len(), 1);
            assert!(
                content.notes[0].start > float_core::BeatTick::ZERO,
                "the one-second injected offset must remain inside the recorded take"
            );
        }
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}

#[test]
fn finalized_midi_take_survives_a_failed_track_commit_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-retry.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 0.0),
            InjectedMidiEvent::note_off(0, 60, 100.0),
        ])
        .unwrap();
    facade.undo(true).unwrap();

    assert!(facade.stop_recording().is_err());
    assert!(!facade.query_state().unwrap().recording.recording);
    facade.redo(true).unwrap();
    facade.stop_recording().unwrap();

    let state = facade.query_state().unwrap();
    let midi_track = state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap();
    assert_eq!(midi_track.clips.len(), 1);
    runtime.close_session().unwrap();
}

#[test]
fn legacy_recording_status_defaults_independent_monitor_metrics() {
    let mut legacy = serde_json::to_value(float_engine::RecordingStatus::default()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("monitor_dropped_events");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("monitor_forward_failures");
    let status: float_engine::RecordingStatus = serde_json::from_value(legacy).unwrap();
    assert_eq!(status.dropped_samples, 0);
    assert_eq!(status.monitor_dropped_events, 0);
    assert_eq!(status.monitor_forward_failures, 0);
    let encoded = serde_json::to_value(status).unwrap();
    assert_eq!(encoded["monitor_dropped_events"], 0);
    assert_eq!(encoded["monitor_forward_failures"], 0);
}

#[test]
fn midi_drop_count_is_consistent_with_concurrent_drain_and_resets_for_the_next_take() {
    const MIDI_RING_CAPACITY: usize = 65_536;
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-drops.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();

    let mut events = Vec::with_capacity(MIDI_RING_CAPACITY + 1);
    events.push(InjectedMidiEvent::note_on(0, 60, 100, 0.0));
    events.push(InjectedMidiEvent::note_off(0, 60, 0.0));
    events.extend((2..MIDI_RING_CAPACITY + 1).map(|_| InjectedMidiEvent {
        at_ms: Some(0.0),
        sample_offset: Some(0),
        status: 0xa0,
        data1: 60,
        data2: 0,
    }));
    facade.inject_midi(events).unwrap();
    // The worker drains concurrently with this N+1-event batch. An empty ring
    // can lose at most one event, but zero loss is also correct when it drains.
    // Exact overflow/retention counts are covered by the engine's bounded tests;
    // this integration test checks per-take status consistency, not forced loss.
    let during = facade.query_state().unwrap().recording;
    assert!(
        during.dropped_samples <= 1,
        "N+1 events must drop zero or one event, got {}",
        during.dropped_samples
    );
    let first = facade.stop_recording().unwrap();
    assert_eq!(
        first.dropped_samples, during.dropped_samples,
        "stop must preserve the exact per-take count, not double it"
    );
    assert_eq!(
        facade.query_state().unwrap().recording.dropped_samples,
        during.dropped_samples,
        "the finalized count must remain visible after stop"
    );

    let second_started = facade.start_recording().unwrap();
    assert_eq!(second_started.dropped_samples, 0);
    assert_eq!(second_started.monitor_dropped_events, 0);
    assert_eq!(second_started.monitor_forward_failures, 0);
    assert_eq!(facade.query_state().unwrap().recording.dropped_samples, 0);
    let second = facade.stop_recording().unwrap();
    assert_eq!(second.dropped_samples, 0);
    assert_eq!(facade.query_state().unwrap().recording.dropped_samples, 0);
    runtime.close_session().unwrap();
}

// Only these unavailable-processor fixtures need the diagnostic Legacy backend.
// Keep the suite's environment untouched; --exact and the marker prevent recursion.
fn legacy_fixture_child(test: &str) -> bool {
    const MARKER: &str = "FLOAT_TEST_LEGACY_PROCESSOR_FIXTURE";
    if let Some(selected) = std::env::var_os(MARKER) {
        assert_eq!(selected, std::ffi::OsStr::new(test));
        assert_eq!(
            std::env::var_os("FLOAT_MUSIC_MAKING_ENGINE").as_deref(),
            Some(std::ffi::OsStr::new("0"))
        );
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(MARKER, test)
        .env("FLOAT_MUSIC_MAKING_ENGINE", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Legacy fixture failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "Legacy child must execute the exact test"
    );
    false
}

#[test]
fn recording_before_play_defers_vendor_capture_and_rejects_complete_handoff() {
    if !legacy_fixture_child(
        "recording_before_play_defers_vendor_capture_and_rejects_complete_handoff",
    ) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("record-save.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    facade
        .apply_batch(Batch::new(
            "Unavailable effect",
            vec![Command::InsertEffect(float_core::InsertEffect {
                track,
                instance: float_core::InstanceId::from_uuid(uuid::Uuid::new_v4()),
                plugin_id: "vst3:dev.floatdaw.missing-gui-audit-plugin".into(),
                at: 0,
            })],
        ))
        .unwrap();
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    facade.start_recording().unwrap();
    assert!(!facade.query_state().unwrap().transport.playing);
    facade.save_project().unwrap();
    let saved = facade.query_state().unwrap();
    assert!(saved.recording.recording);
    assert!(saved.plugin_state_capture_deferred);
    assert!(matches!(
        facade.save_complete_project(),
        Err(float_desktop::DesktopError::PluginStateIncomplete)
    ));
    facade
        .inject_midi(vec![
            InjectedMidiEvent::note_on(0, 60, 100, 0.0),
            InjectedMidiEvent::note_off(0, 60, 100.0),
        ])
        .unwrap();
    facade.stop_recording().unwrap();
    facade.save_project().unwrap();
    assert!(!facade.query_state().unwrap().plugin_state_capture_deferred);
    runtime.close_session().unwrap();
}

#[test]
fn injected_midi_is_audible_during_stopped_transport_recording() {
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("midi-monitor.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Midi);
    let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    facade
        .apply_batch(Batch::new(
            "Monitor instrument",
            vec![
                Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.synth".into(),
                    at: 0,
                }),
                Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "release_ms".to_owned(),
                    value: 1.0,
                }),
            ],
        ))
        .unwrap();
    facade
        .arm_recording(Some(track), Some("midi-inject".to_owned()), 0)
        .unwrap();
    let revision = facade.query_state().unwrap().revision;
    facade.start_recording().unwrap();
    facade
        .inject_midi(vec![
            InjectedMidiEvent {
                at_ms: Some(0.0),
                sample_offset: None,
                status: 0xa0,
                data1: 60,
                data2: 80,
            },
            InjectedMidiEvent::note_on(0, 60, 100, 0.0),
            InjectedMidiEvent::note_off(0, 60, 500.0),
        ])
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut heard = false;
    while std::time::Instant::now() < deadline {
        if facade
            .query_track_meters()
            .unwrap()
            .iter()
            .any(|meter| meter.track_id == track && meter.peak_l > 0.001)
        {
            heard = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        heard,
        "MIDI monitor must produce audio while timeline is stopped"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        facade
            .query_track_meters()
            .unwrap()
            .iter()
            .any(|meter| meter.track_id == track && meter.peak_l > 0.001),
        "polyphonic aftertouch must be ignored, and a future note-off must not be forwarded early"
    );
    assert_eq!(facade.query_state().unwrap().revision, revision);
    let preview_before = facade.query_state().unwrap();
    assert!(!preview_before.transport.playing);
    std::thread::sleep(Duration::from_millis(60));
    let preview_after = facade.query_state().unwrap();
    assert!(
        preview_after.recording.preview_frames > preview_before.recording.preview_frames,
        "recording preview clock should advance while transport is stopped"
    );
    assert!(!preview_after.transport.playing);
    facade
        .inject_midi(vec![InjectedMidiEvent::note_off(0, 60, 100.0)])
        .unwrap();
    facade.stop_recording().unwrap();
    runtime.close_session().unwrap();
}
