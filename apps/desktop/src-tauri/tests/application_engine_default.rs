//! Production boot admission tests. Child processes isolate environment overrides.
use std::path::Path;

use float_core::{
    MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, TempoMap, TimeSignature, Track,
    TrackId, TrackKind,
};
use float_desktop::AudioMode;
use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};

fn options(project: &Path, config: &Path, force_new: bool) -> BootOptions {
    BootOptions {
        project_dir: project.to_owned(),
        force_new,
        app_version: "test".into(),
        config_dir: config.to_owned(),
        work_root: config.join("working"),
        audio: AudioMode::Null,
        plugin_catalog: None,
    }
}

fn legacy_project(unsupported_plugin: bool) -> Project {
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let tracks = if unsupported_plugin {
        vec![Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            TrackKind::Audio,
            "Unavailable processor must be preserved",
            vec![],
            vec![float_core::EffectInstance::new(
                float_core::InstanceId::from_uuid(uuid::Uuid::new_v4()),
                float_core::PluginId {
                    backend: float_core::PluginBackendKind::Au,
                    id: "float.test.unavailable.application-admission".into(),
                },
                "retained-slot",
                0,
            )],
            vec![],
            Default::default(),
        )]
    } else {
        vec![]
    };
    Project::new(meta, tracks, MixerState::default(), vec![]).unwrap()
}

#[test]
fn application_engine_boot_contract() {
    const CHILD: &str = "FLOAT_TEST_APPLICATION_ENGINE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        for flag in [None, Some("1"), Some("0"), Some("invalid")] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "application_engine_boot_contract", "--nocapture"])
                .env(CHILD, "1")
                .env_remove("FLOAT_MUSIC_MAKING_ENGINE");
            if let Some(flag) = flag {
                child.env("FLOAT_MUSIC_MAKING_ENGINE", flag);
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "flag={flag:?}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let project = dir.path().join("fresh");
    let flag = std::env::var("FLOAT_MUSIC_MAKING_ENGINE").ok();
    let prompter = NonInteractivePrompter::default();
    let booted = boot_runtime(&options(&project, &config, true), &prompter);
    if flag.as_deref() == Some("invalid") {
        let error = booted.err().expect("invalid flag must reject").to_string();
        assert!(error.contains("FLOAT_MUSIC_MAKING_ENGINE"));
        assert!(
            !project.exists(),
            "invalid flags must not create project storage"
        );
        let reserved = dir.path().join("reserved.floatproj");
        std::fs::File::create_new(&reserved).unwrap();
        assert!(boot_runtime(&options(&reserved, &config, true), &prompter).is_err());
        assert!(
            !reserved.exists(),
            "invalid flag releases a reserved new document"
        );
        return;
    }
    let booted = booted.unwrap();
    let legacy = flag.as_deref() == Some("0");
    let loaded = float_persist::load_project(&project).into_loaded().unwrap();
    assert_eq!(loaded.project().mixer().master_track().is_none(), legacy);
    booted.runtime.shutdown().unwrap();
    // Reopening uses the same policy, not a distinct default constructor.
    let reopened = boot_runtime(&options(&project, &config, false), &prompter).unwrap();
    assert_eq!(
        reopened.facade.query_state().unwrap().tracks.len(),
        usize::from(!legacy)
    );
    reopened.runtime.shutdown().unwrap();

    let old_path = dir.path().join("old");
    let old = legacy_project(false);
    float_persist::save_project(&old_path, &old, ProjectRevision::new(7), "old").unwrap();
    let bytes = std::fs::read(old_path.join("project.json")).unwrap();
    let opened = boot_runtime(&options(&old_path, &config, false), &prompter).unwrap();
    assert_eq!(opened.facade.revision().unwrap(), 7);
    let state = opened.facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), usize::from(!legacy));
    assert_eq!(state.has_unsaved_changes, !legacy);
    assert_eq!(std::fs::read(old_path.join("project.json")).unwrap(), bytes);
    opened.facade.save_project().unwrap();
    assert!(!opened.facade.query_state().unwrap().has_unsaved_changes);
    let saved = float_persist::load_project(&old_path)
        .into_loaded()
        .unwrap();
    assert_eq!(saved.project().meta(), old.meta());
    assert_eq!(saved.revision(), ProjectRevision::new(7));
    let master = saved.project().mixer().master_track();
    opened.runtime.shutdown().unwrap();
    let reopened = boot_runtime(&options(&old_path, &config, false), &prompter).unwrap();
    assert!(!reopened.facade.query_state().unwrap().has_unsaved_changes);
    assert_eq!(
        float_persist::load_project(&old_path)
            .into_loaded()
            .unwrap()
            .project()
            .mixer()
            .master_track(),
        master
    );
    reopened.runtime.shutdown().unwrap();

    let unsupported_path = dir.path().join("unsupported");
    float_persist::save_project(
        &unsupported_path,
        &legacy_project(true),
        ProjectRevision::ZERO,
        "old",
    )
    .unwrap();
    let bytes = std::fs::read(unsupported_path.join("project.json")).unwrap();
    let history = b"deliberately malformed history suffix\n";
    std::fs::write(unsupported_path.join("history.jsonl"), history).unwrap();
    let result = boot_runtime(&options(&unsupported_path, &config, false), &prompter);
    if legacy {
        result.unwrap().runtime.shutdown().unwrap();
    } else {
        let error = result
            .err()
            .expect("Music must not silently switch engines")
            .to_string();
        assert!(error.contains("Music engine"), "{error}");
        assert!(error.contains("No Legacy fallback"), "{error}");
        assert_eq!(
            std::fs::read(unsupported_path.join("project.json")).unwrap(),
            bytes
        );
        assert_eq!(
            std::fs::read(unsupported_path.join("history.jsonl")).unwrap(),
            history
        );
    }

    // settings.json has no engine-profile field: malformed settings cannot become an override.
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"), b"{invalid").unwrap();
    let invalid_path = dir.path().join("bad-settings");
    let error = boot_runtime(&options(&invalid_path, &config, true), &prompter)
        .err()
        .expect("invalid settings must fail before project creation")
        .to_string();
    assert!(error.contains("Invalid application settings"), "{error}");
    assert!(!invalid_path.exists());
}
