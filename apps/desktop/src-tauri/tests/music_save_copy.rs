//! Music-mode directory-to-container characterization through the native facade.

use std::path::Path;
use std::process::Command as ProcessCommand;

use float_core::{
    AddClip, AddTrack, Batch, BeatTick, ClipContent, ClipExtent, ClipId, ClipPlacement, Command,
    InsertEffect, InstanceId, MidiClipContent, Note, SetTrackParam, TrackId, TrackKind, TrackParam,
};
use float_desktop::AudioMode;
use float_desktop::boot::{
    BackupPolicy, BootOptions, BootedRuntime, NonInteractivePrompter, UncleanShutdownPolicy,
    boot_runtime,
};
use float_tools::SampleRange;

fn boot(path: &Path, config: &Path, force_new: bool) -> BootedRuntime {
    boot_runtime(
        &BootOptions {
            project_dir: path.to_owned(),
            force_new,
            app_version: "music-save-copy-test".into(),
            config_dir: config.to_owned(),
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

#[test]
fn music_save_copy() {
    const CHILD: &str = "FLOAT_TEST_MUSIC_SAVE_COPY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = ProcessCommand::new(std::env::current_exe().unwrap())
            .args(["--exact", "music_save_copy", "--nocapture"])
            .env(CHILD, "1")
            .env("FLOAT_MUSIC_MAKING_ENGINE", "1")
            .status()
            .unwrap();
        assert!(status.success(), "Music-mode child failed: {status}");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.floatproj");
    let copy = dir.path().join("copy.floatproj");
    let wav = dir.path().join("input.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for i in 0..4_800 {
        writer.write_sample((i as f32 * 0.1).sin() * 0.3).unwrap();
    }
    writer.finalize().unwrap();

    let BootedRuntime {
        runtime, facade, ..
    } = boot(&original, &dir.path().join("config-a"), true);
    facade.import_media_path(&wav).unwrap();
    let track = TrackId::from_uuid(uuid::Uuid::new_v4());
    let len = BeatTick::new(960_000).unwrap();
    facade
        .apply_batch(Batch::new(
            "Add synth",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Synth".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance: InstanceId::from_uuid(uuid::Uuid::new_v4()),
                    plugin_id: "builtin:float.synth".into(),
                    at: 0,
                }),
                Command::AddClip(AddClip {
                    track,
                    clip: ClipId::from_uuid(uuid::Uuid::new_v4()),
                    placement: ClipPlacement::Musical {
                        start: BeatTick::ZERO,
                    },
                    extent: ClipExtent::Musical { len },
                    content: ClipContent::Midi(MidiClipContent {
                        notes: vec![Note {
                            channel: 0,
                            start: BeatTick::ZERO,
                            len,
                            key: 60,
                            velocity: 110,
                        }],
                        events: vec![],
                        local_start: BeatTick::ZERO,
                        local_len: len,
                    }),
                }),
            ],
        ))
        .unwrap();
    let range = SampleRange {
        start_sample: 0,
        end_sample: 4_096,
    };
    let before = facade.render_preview(range).unwrap().audio;
    assert!(before.iter().any(|s| s.abs() > 1e-6));
    let state = facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), 3);
    assert!(state.has_unsaved_changes);
    facade.convert_to_single_file(&copy).unwrap();
    assert!(original.is_dir());
    assert!(float_persist::container::is_project_container(&copy));
    assert!(facade.is_directory_project());
    let saved = facade.query_state().unwrap();
    assert_eq!(saved.project_path, original);
    assert!(!saved.has_unsaved_changes);
    assert!(!saved.plugin_state_capture_deferred && !saved.plugin_state_capture_incomplete);
    let saved_project = float_persist::load_project(&original)
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    assert_eq!(saved_project.pool().len(), 1);
    for kind in [TrackKind::Master, TrackKind::Audio, TrackKind::Midi] {
        assert_eq!(
            saved_project
                .tracks()
                .iter()
                .filter(|t| t.kind() == kind)
                .count(),
            1
        );
    }
    let history = std::fs::read(original.join("history.jsonl")).unwrap();
    assert!(!history.is_empty());
    facade
        .apply_batch(Batch::new(
            "Mute synth after copying",
            vec![Command::SetTrackParam(SetTrackParam {
                track,
                value: TrackParam::Mute(true),
            })],
        ))
        .unwrap();
    let without_synth = facade.render_preview(range).unwrap().audio;
    assert!(
        without_synth.iter().any(|s| s.abs() > 1e-6),
        "imported audio must contribute to the mix"
    );
    assert!(
        before
            .iter()
            .zip(&without_synth)
            .any(|(a, b)| (a - b).abs() > 1e-6),
        "synth must contribute to the mix"
    );
    runtime.shutdown().unwrap();
    let moved = dir.path().join("original-away.floatproj");
    std::fs::rename(&original, &moved).unwrap();
    std::fs::remove_file(&wav).unwrap();

    let BootedRuntime {
        runtime, facade, ..
    } = boot(&copy, &dir.path().join("config-b"), false);
    let reopened = facade.query_state().unwrap();
    assert_eq!(reopened.project_path, copy);
    assert!(reopened.load_notice.is_none());
    assert!(!facade.is_directory_project());
    assert!(reopened.media_issues.is_empty());
    assert_eq!(reopened.revision, saved.revision);
    assert!(!reopened.prior_history.is_empty());
    let restored = float_persist::load_project(facade.project_dir())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    assert_eq!(
        float_persist::serialize_project_json(
            &saved_project,
            float_core::ProjectRevision::ZERO,
            "comparison"
        )
        .unwrap(),
        float_persist::serialize_project_json(
            &restored,
            float_core::ProjectRevision::ZERO,
            "comparison"
        )
        .unwrap()
    );
    assert_eq!(
        std::fs::read(facade.project_dir().join("history.jsonl")).unwrap(),
        history
    );
    let after = facade.render_preview(range).unwrap().audio;
    assert!(after.iter().any(|s| s.abs() > 1e-6));
    assert_eq!(before.len(), after.len());
    assert!(before.iter().zip(&after).all(|(a, b)| (a - b).abs() < 1e-5));
    runtime.shutdown().unwrap();
    std::fs::rename(moved, &original).unwrap();
    assert!(original.is_dir());
}
