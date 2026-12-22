//! Non-interactive boot contract: every startup question is answered by policy, never by a
//! dialog, and the same runtime the GUI uses comes up without Tauri.

use std::path::Path;
use std::sync::Mutex;

use float_core::{
    ActionSource, AddTrack, Batch, Command, MixerState, Project, ProjectId, ProjectMeta,
    ProjectRevision, TempoMap, TimeSignature, TrackId, TrackKind,
};
use float_desktop::AudioMode;
use float_desktop::boot::{
    BackupPolicy, BootOptions, BootedRuntime, NonInteractivePrompter, RecoveryChoice,
    StartupPrompter, UncleanShutdownPolicy, boot_runtime, now_unix_seconds,
};

/// Records which questions were asked so tests can assert the exact policy path.
struct RecordingPrompter {
    inner: NonInteractivePrompter,
    asked: Mutex<Vec<&'static str>>,
}

impl RecordingPrompter {
    fn new(on_unclean: UncleanShutdownPolicy) -> Self {
        Self {
            inner: NonInteractivePrompter {
                on_unclean,
                on_backup: BackupPolicy::Abort,
            },
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<&'static str> {
        self.asked.lock().unwrap().clone()
    }
}

impl StartupPrompter for RecordingPrompter {
    fn confirm_autosave_recovery(&self, message: &str) -> RecoveryChoice {
        self.asked.lock().unwrap().push("autosave");
        self.inner.confirm_autosave_recovery(message)
    }

    fn confirm_backup(&self, notice: &str) -> bool {
        self.asked.lock().unwrap().push("backup");
        self.inner.confirm_backup(notice)
    }

    fn report_recovery_required(&self, notice: &str) {
        self.asked.lock().unwrap().push("recovery");
        self.inner.report_recovery_required(notice);
    }
}

fn options(project_dir: &Path, config_dir: &Path, force_new: bool) -> BootOptions {
    BootOptions {
        project_dir: project_dir.to_path_buf(),
        force_new,
        app_version: "test".to_owned(),
        config_dir: config_dir.to_path_buf(),
        work_root: config_dir.join("work"),
        audio: AudioMode::Null,
        plugin_catalog: None,
    }
}

fn add_track_batch() -> Batch {
    Batch::new(
        "add",
        vec![Command::AddTrack(AddTrack {
            id: TrackId::from_uuid(uuid::Uuid::new_v4()),
            kind: TrackKind::Audio,
            name: "Agent".to_owned(),
        })],
    )
}

#[test]
fn fresh_project_boots_without_asking_anything() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fresh.floatproj");
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&project, dir.path(), true), &prompter).unwrap();
    assert!(prompter.asked().is_empty(), "a new project must not prompt");
    let state = facade.query_state().unwrap();
    assert_eq!(state.revision, 0);
    assert_eq!(state.tracks.len(), 1);
    assert_eq!(state.tracks[0].kind, TrackKind::Master);
    // The null audio host reports itself as running so transport-dependent code behaves as
    // with a device.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let backend = facade.query_state().unwrap().backend;
        if backend.state == "running" {
            assert!(backend.detail.contains("Null backend"));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "audio host never became running: {backend:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    runtime.shutdown().unwrap();
    runtime.shutdown().unwrap();
    assert!(
        facade.query_state().is_err(),
        "facade handles must see the stopped service"
    );
    let (guard, _) = float_persist::SessionGuard::acquire(&project, 0).unwrap();
    guard.close().unwrap();
}

#[test]
fn explicit_audio_rate_resamples_the_graph_it_paces() {
    // A 48 kHz project opened with an explicit 96 kHz setting used to be paced at
    // 96 kHz while its graph stayed at 48 kHz, so everything played at double
    // speed. The host must run the graph at the rate it was compiled for.
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("rate.floatproj");
    let config = dir.path().join("config");
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&project, &config, true), &prompter).unwrap();
        assert_eq!(facade.query_state().unwrap().sample_rate, 48_000);
        facade.save_project().unwrap();
        runtime.shutdown().unwrap();
    }
    let mut settings = float_desktop::settings::AppSettings::default();
    settings.audio.sample_rate = Some(96_000);
    float_desktop::settings::save_settings(&config.join("settings.json"), &settings).unwrap();

    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&project, &config, false), &prompter).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let state = facade.query_state().unwrap();
        if state.backend.state == "running" {
            assert_eq!(state.backend.sr_mode.project_sr, 96_000);
            assert_eq!(
                state.sample_rate, 96_000,
                "the graph must be compiled at the rate the host paces"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "audio host never became running: {:?}",
            state.backend
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    runtime.shutdown().unwrap();
}

#[test]
fn unclean_shutdown_is_resolved_by_policy_not_dialog() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("unclean.floatproj");
    let config = dir.path().join("config");

    // Session 1: create, edit, autosave, then "crash" (drop without closing the session).
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&project, &config, true), &prompter).unwrap();
        facade.save_project().unwrap();
        facade
            .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
            .unwrap();
        assert_eq!(facade.revision().unwrap(), 1);
        facade.autosave(1).unwrap();
        drop(runtime);
    }

    // Session 2: policy = discard → asked once, committed generation (revision 0) loads.
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&project, &config, false), &prompter).unwrap();
        assert_eq!(prompter.asked(), vec!["autosave"]);
        assert_eq!(facade.query_state().unwrap().tracks.len(), 1); // explicit Master
        drop(runtime);
    }

    // Session 3: policy = recover → the autosaved track is restored.
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Recover);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&project, &config, false), &prompter).unwrap();
        assert_eq!(prompter.asked(), vec!["autosave"]);
        assert_eq!(facade.query_state().unwrap().tracks.len(), 2);
        runtime.close_session().unwrap();
    }

    // Session 4: clean shutdown → nothing to ask.
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime { runtime, .. } =
        boot_runtime(&options(&project, &config, false), &prompter).unwrap();
    assert!(prompter.asked().is_empty());
    runtime.close_session().unwrap();
}

#[test]
fn launch_args_headless_path_never_reaches_dialog_code() {
    // Source-level lint: the only dialog call sites in lib.rs must be inside DialogPrompter or
    // the interactive project chooser, both unreachable when `dialogs_allowed()` is false.
    let lib =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let boot = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/float-runtime/src/boot.rs"),
    )
    .unwrap();
    let headless = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../crates/float-runtime/src/headless.rs"),
    )
    .unwrap();
    assert!(!boot.contains("dialog()"), "boot.rs must stay dialog-free");
    assert!(
        !headless.contains("dialog()"),
        "headless.rs must stay dialog-free"
    );
    assert!(
        !boot.contains("tauri::") && !headless.contains("tauri::"),
        "boot.rs and headless.rs must not depend on Tauri"
    );
    assert!(
        lib.contains("if !args.dialogs_allowed()"),
        "select_project_dir must short-circuit before any dialog when non-interactive"
    );
}

#[test]
fn production_boot_runs_expired_recovery_blob_gc_while_holding_session_lease() {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("gc-startup.floatproj");
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xC4_001)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    float_persist::save_project(&project_dir, &project, ProjectRevision::new(2), "test").unwrap();
    let blob = float_persist::store_plugin_state(&project_dir, b"recovery-only-state").unwrap();
    let blob_path = project_dir
        .join(float_persist::PLUGIN_STATE_DIR)
        .join(&blob.hash);
    assert!(blob_path.is_file());
    let old_capture_time =
        now_unix_seconds().saturating_sub(float_persist::DEFAULT_GC_GRACE_SECONDS + 1);
    float_persist::record_recovery_plugin_state_candidates(
        &project_dir,
        1,
        std::slice::from_ref(&blob.hash),
        old_capture_time,
    )
    .unwrap();

    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&project_dir, dir.path(), false), &prompter).unwrap();
    assert_eq!(facade.query_state().unwrap().revision, 2);
    assert!(
        !blob_path.exists(),
        "production startup must sweep expired, unreferenced recovery blobs"
    );
    // The runtime still owns the exclusive session lease while startup GC has completed.
    assert!(float_persist::SessionGuard::acquire(&project_dir, 0).is_err());
    runtime.close_session().unwrap();
}

#[test]
fn single_file_project_round_trips_through_its_working_copy() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let document = dir.path().join("Song.floatproj");
    // The startup hub reserves a new single-file project as an empty file.
    std::fs::File::create_new(&document).unwrap();

    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&document, &config, true), &prompter).unwrap();
    assert!(document.is_file());
    assert!(float_persist::container::is_project_container(&document));
    assert_eq!(facade.container(), Some(document.as_path()));
    assert_eq!(facade.query_state().unwrap().project_path, document);
    let work_dir = facade.project_dir().to_path_buf();
    assert!(work_dir.starts_with(config.join("work")));

    facade
        .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
        .unwrap();
    facade.save_project().unwrap();
    runtime.shutdown().unwrap();
    assert!(
        !work_dir.exists(),
        "a fully saved working copy is discarded on clean shutdown"
    );

    // Reopening extracts the saved file again, as another machine would.
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&document, &config, false), &prompter).unwrap();
    assert!(prompter.asked().is_empty());
    let state = facade.query_state().unwrap();
    assert_eq!(state.revision, 1);
    assert_eq!(state.tracks.len(), 2); // Master + Audio
    assert_eq!(state.project_path, document);
    runtime.shutdown().unwrap();
}

#[test]
fn unsaved_single_file_work_survives_a_crash() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let document = dir.path().join("Crash.floatproj");
    std::fs::File::create_new(&document).unwrap();
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&document, &config, true), &prompter).unwrap();
        facade
            .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
            .unwrap();
        facade.autosave(1).unwrap();
        // Simulated crash: the session is never closed and nothing is packed.
        drop(runtime);
    }
    let packed = std::fs::read(&document).unwrap();

    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Recover);
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options(&document, &config, false), &prompter).unwrap();
    assert_eq!(prompter.asked(), vec!["autosave"]);
    assert_eq!(facade.query_state().unwrap().tracks.len(), 2);
    assert_eq!(
        std::fs::read(&document).unwrap(),
        packed,
        "recovery restores into the working copy; the file changes only on save"
    );
    runtime.shutdown().unwrap();
}

#[test]
fn failed_new_single_file_project_releases_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    // A file as the work root makes preparing the working copy fail.
    std::fs::write(&config, b"not a directory").unwrap();
    let document = dir.path().join("Broken.floatproj");
    std::fs::File::create_new(&document).unwrap();
    let mut broken = options(&document, &config, true);
    broken.work_root = config.join("work");
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    assert!(boot_runtime(&broken, &prompter).is_err());
    assert!(
        !document.exists(),
        "a new project that never opened must not block its name"
    );
}

fn boot_new(path: &Path, config: &Path) -> BootedRuntime {
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    boot_runtime(&options(path, config, true), &prompter).unwrap()
}

fn boot_existing(path: &Path, config: &Path) -> BootedRuntime {
    let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Discard);
    boot_runtime(&options(path, config, false), &prompter).unwrap()
}

#[test]
fn legacy_directory_project_opens_and_saves_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let legacy = dir.path().join("Legacy.floatproj");

    // An old macOS package or folder project: a directory, not a single file.
    let BootedRuntime {
        runtime, facade, ..
    } = boot_new(&legacy, &config);
    assert!(legacy.is_dir());
    assert!(facade.container().is_none());
    assert!(facade.is_directory_project());
    runtime.shutdown().unwrap();

    let BootedRuntime {
        runtime, facade, ..
    } = boot_existing(&legacy, &config);
    facade
        .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
        .unwrap();
    facade.save_project().unwrap();
    runtime.shutdown().unwrap();

    // Saved where it was: still the same directory, never silently turned into a file.
    assert!(legacy.is_dir());
    assert!(legacy.join("project.json").is_file());
    let BootedRuntime {
        runtime, facade, ..
    } = boot_existing(&legacy, &config);
    assert_eq!(facade.query_state().unwrap().tracks.len(), 2);
    assert_eq!(facade.query_state().unwrap().project_path, legacy);
    runtime.shutdown().unwrap();
}

#[test]
fn directory_project_converts_to_a_separate_single_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let legacy = dir.path().join("Legacy.floatproj");
    let converted = dir.path().join("Legacy (single file).floatproj");

    let BootedRuntime {
        runtime, facade, ..
    } = boot_new(&legacy, &config);
    // Unsaved edits are included: conversion saves first.
    facade
        .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
        .unwrap();

    // Rejected targets leave nothing behind.
    assert!(
        facade
            .convert_to_single_file(&dir.path().join("wrong.extension"))
            .is_err()
    );
    assert!(
        facade
            .convert_to_single_file(&legacy.join("inside.floatproj"))
            .is_err()
    );
    assert!(!dir.path().join("wrong.extension").exists());
    assert!(!legacy.join("inside.floatproj").exists());

    facade.convert_to_single_file(&converted).unwrap();
    assert!(float_persist::container::is_project_container(&converted));
    // The original stays an open, editable directory project.
    assert!(legacy.is_dir());
    assert!(facade.is_directory_project());
    // An existing file is never replaced.
    assert!(facade.convert_to_single_file(&converted).is_err());
    runtime.shutdown().unwrap();
    assert!(legacy.is_dir());

    let BootedRuntime {
        runtime, facade, ..
    } = boot_existing(&converted, &config);
    assert_eq!(facade.query_state().unwrap().tracks.len(), 2);
    assert!(!facade.is_directory_project());
    assert!(matches!(
        facade.convert_to_single_file(&dir.path().join("Again.floatproj")),
        Err(float_desktop::DesktopError::AlreadySingleFile)
    ));
    runtime.shutdown().unwrap();
}

#[test]
fn save_with_nothing_new_does_not_repack_the_container() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let document = dir.path().join("Quiet.floatproj");
    std::fs::File::create_new(&document).unwrap();
    let BootedRuntime {
        runtime, facade, ..
    } = boot_new(&document, &config);
    facade
        .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
        .unwrap();
    facade.save_project().unwrap();
    let first = std::fs::read(&document).unwrap();
    facade.save_project().unwrap();
    assert_eq!(
        std::fs::read(&document).unwrap(),
        first,
        "an unchanged revision must not rewrite the container"
    );
    facade
        .apply_batch_with_metadata(add_track_batch(), ActionSource::Ui, None, None)
        .unwrap();
    facade.save_project().unwrap();
    assert_ne!(std::fs::read(&document).unwrap(), first);
    runtime.shutdown().unwrap();
}
