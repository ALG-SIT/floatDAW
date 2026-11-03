//! Source-level checks that native close and quit enter the safety path.
// Guard the native event registrations as well as the decision tests in lib.rs.
#[test]
fn native_window_close_and_os_quit_are_intercepted() {
    let source = include_str!("../src/lib.rs");
    assert!(
        source.contains("api.prevent_close()"),
        "main-window close bypasses unsaved confirmation"
    );
    assert!(
        source.contains("api.prevent_exit()"),
        "OS quit bypasses unsaved confirmation"
    );
}

#[test]
fn application_menu_quit_routes_to_native_close_guard() {
    let source = include_str!("../src/lib.rs");
    assert!(
        source.contains("\"app.quit\""),
        "application quit must have a custom event id"
    );
    assert!(
        source.contains("Some(\"CmdOrCtrl+Q\")"),
        "quit accelerator must be registered"
    );
    assert!(
        !source.contains("PredefinedMenuItem::quit(app, None)"),
        "predefined quit terminates without the close guard"
    );
    let handler = source
        .split(".on_menu_event(|app, event| {")
        .nth(1)
        .unwrap()
        .split(".setup(move |app|")
        .next()
        .unwrap();
    assert!(
        handler.contains("action == \"app.quit\"") && handler.contains("begin_close(app.clone())"),
        "quit event must enter the close guard"
    );
}

#[test]
fn incomplete_capture_stays_dirty_and_complete_save_refuses_to_close() {
    use float_core::{AddTrack, Batch, Command, InsertEffect, InstanceId, TrackId, TrackKind};
    use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    use float_desktop::{AudioMode, DesktopError, HandoffDecision, decide_handoff};
    use tauri_plugin_dialog::MessageDialogResult;
    use uuid::Uuid;
    let dir = tempfile::tempdir().unwrap();
    let booted = boot_runtime(
        &BootOptions {
            project_dir: dir.path().join("close.floatproj"),
            force_new: true,
            app_version: "close-test".into(),
            config_dir: dir.path().join("config"),
            work_root: dir.path().join("work"),
            audio: AudioMode::Null,
            plugin_catalog: None,
        },
        &NonInteractivePrompter::default(),
    )
    .unwrap();
    let track = TrackId::from_uuid(Uuid::new_v4());
    booted
        .facade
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
                    instance: InstanceId::from_uuid(Uuid::new_v4()),
                    plugin_id: "vst3:missing-capture-test".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    assert!(matches!(
        booted.facade.save_complete_project(),
        Err(DesktopError::PluginStateIncomplete)
    ));
    assert!(booted.facade.has_unsaved_changes().unwrap());
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Yes),
        HandoffDecision::SaveAndSpawn
    );
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::No),
        HandoffDecision::SpawnWithoutSaving
    );
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Cancel),
        HandoffDecision::Cancel
    );
}

#[test]
fn dock_quit_installs_native_termination_guard() {
    let source = include_str!("../src/lib.rs");
    assert!(
        source.contains("macos_terminate::install(&app_handle)"),
        "Dock Quit bypasses the native close guard"
    );
}
