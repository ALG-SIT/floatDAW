//! Headless end-to-end recording coverage using synthetic inputs.

use std::path::Path;
use std::time::Duration;

use float_core::{AddTrack, Batch, Command, TrackId, TrackKind};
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
            audio: AudioMode::Null,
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
fn failed_start_recording_rolls_back_the_count_in_transport() {
    // Arming a count-in makes `start_recording` seek, play, and force the metronome on
    // *before* it knows whether the input device can actually be opened. If opening the
    // device then fails (as it does here, for a file input that does not exist), a
    // half-applied start must not leave the transport running a count-in with the
    // metronome stuck on and no recording to show for it.
    let directory = tempfile::tempdir().unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot(
        &directory.path().join("count_in_failure.floatproj"),
        directory.path(),
    );
    let track = add_track(&facade, TrackKind::Audio);
    // A count-in needs pre-roll room: at sample 0 there is none, so the transport
    // would stay put regardless of the fix. Seek well into the timeline first.
    facade
        .transport_control(float_desktop::TransportAction::Seek { sample: 480_000 })
        .unwrap();

    let before = facade.query_state().unwrap().transport;
    assert!(!before.playing);
    assert!(!before.metronome_enabled);
    assert_eq!(before.position_sample, 480_000);

    let missing = directory.path().join("does-not-exist.wav");
    facade
        .arm_recording(Some(track), Some(format!("file:{}", missing.display())), 1)
        .unwrap();
    facade
        .start_recording()
        .expect_err("opening a nonexistent file input must fail");

    let after = facade.query_state().unwrap().transport;
    assert!(
        !after.playing,
        "a failed start_recording must not leave the transport playing its count-in"
    );
    assert!(
        !after.metronome_enabled,
        "a failed start_recording must restore the pre-count-in metronome state"
    );
    assert_eq!(
        after.position_sample, before.position_sample,
        "a failed start_recording must restore the pre-count-in transport position"
    );
    assert!(!facade.query_state().unwrap().recording.recording);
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
    facade.stop_recording().unwrap();
    let state = facade.query_state().unwrap();
    let clip = &state
        .tracks
        .iter()
        .find(|item| item.track_id == track)
        .unwrap()
        .clips[0];
    match &clip.content {
        float_core::ClipContent::Midi(content) => assert!(!content.notes.is_empty()),
        other => panic!("expected MIDI clip, got {other:?}"),
    }
    runtime.close_session().unwrap();
}
