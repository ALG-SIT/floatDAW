//! Non-interactive boot contract: every startup question is answered by policy, never by a
//! dialog, and the same runtime the GUI uses comes up without Tauri.

use std::path::Path;
use std::sync::Mutex;

use float_core::{ActionSource, AddTrack, Batch, Command, TrackId, TrackKind};
use float_desktop::AudioMode;
use float_desktop::boot::{
    BackupPolicy, BootOptions, BootedRuntime, NonInteractivePrompter, RecoveryChoice,
    StartupPrompter, UncleanShutdownPolicy, boot_runtime,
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
        audio: AudioMode::Null,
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
    assert!(state.tracks.is_empty());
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
        assert_eq!(facade.query_state().unwrap().tracks.len(), 0);
        drop(runtime);
    }

    // Session 3: policy = recover → the autosaved track is restored.
    {
        let prompter = RecordingPrompter::new(UncleanShutdownPolicy::Recover);
        let BootedRuntime {
            runtime, facade, ..
        } = boot_runtime(&options(&project, &config, false), &prompter).unwrap();
        assert_eq!(prompter.asked(), vec!["autosave"]);
        assert_eq!(facade.query_state().unwrap().tracks.len(), 1);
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
    let boot =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/boot.rs")).unwrap();
    let headless =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/headless.rs"))
            .unwrap();
    assert!(!boot.contains("dialog()"), "boot.rs must stay dialog-free");
    assert!(
        !headless.contains("dialog()"),
        "headless.rs must stay dialog-free"
    );
    assert!(
        !boot.contains("tauri::"),
        "boot.rs must not depend on Tauri"
    );
    assert!(
        lib.contains("if !args.dialogs_allowed()"),
        "select_project_dir must short-circuit before any dialog when non-interactive"
    );
}
