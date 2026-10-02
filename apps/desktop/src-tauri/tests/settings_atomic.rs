//! Integration tests for atomic settings persistence, mutual exclusion,
//! lost-update prevention, and corruption protection.

use float_desktop::settings::{
    AppSettings, RecentProject, load_settings, save_settings, update_settings,
};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;

#[test]
fn concurrent_updates_to_same_path_do_not_lose_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");

    // Initialize with empty settings
    save_settings(&path, &AppSettings::default()).expect("failed to seed settings");

    const NUM_THREADS: usize = 16;
    const UPDATES_PER_THREAD: usize = 5;
    let total_expected_entries = NUM_THREADS * UPDATES_PER_THREAD;

    let barrier = Arc::new(Barrier::new(NUM_THREADS));
    let mut handles = Vec::new();

    for thread_idx in 0..NUM_THREADS {
        let path_clone = path.clone();
        let barrier_clone = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            // Synchronize start so threads contend aggressively on the lock
            barrier_clone.wait();

            for iter in 0..UPDATES_PER_THREAD {
                let project_name = format!("project_t{}_i{}", thread_idx, iter);
                let entry = RecentProject {
                    path: PathBuf::from(format!("/tmp/float_projects/{project_name}")),
                    name: project_name,
                    last_opened_unix: (thread_idx * 100 + iter) as i64,
                };

                let res = update_settings(&path_clone, |settings| {
                    settings.recent_projects.push(entry.clone());
                    Ok(())
                });
                assert!(res.is_ok(), "update_settings failed: {:?}", res.err());
            }
        }));
    }

    for handle in handles {
        handle.join().expect("thread panicked");
    }

    let final_settings = load_settings(&path).expect("failed to load final settings");
    assert_eq!(
        final_settings.recent_projects.len(),
        total_expected_entries,
        "Lost updates detected! Expected {} entries, got {}",
        total_expected_entries,
        final_settings.recent_projects.len()
    );

    // Verify all distinct projects are present
    for thread_idx in 0..NUM_THREADS {
        for iter in 0..UPDATES_PER_THREAD {
            let expected_name = format!("project_t{}_i{}", thread_idx, iter);
            assert!(
                final_settings
                    .recent_projects
                    .iter()
                    .any(|p| p.name == expected_name),
                "Missing project entry: {}",
                expected_name
            );
        }
    }
}

#[test]
fn temp_staging_failure_preserves_original_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");

    // 1. Initial valid settings
    let mut original = AppSettings::default();
    original.general.language = "ja".to_owned();
    original.audio.sample_rate = Some(96000);
    save_settings(&path, &original).expect("initial save failed");

    // Read back to confirm baseline
    let loaded = load_settings(&path).unwrap();
    assert_eq!(loaded.general.language, "ja");
    assert_eq!(loaded.audio.sample_rate, Some(96000));

    // Case A: Mutation closure returns an error (aborted staging)
    let abort_res: Result<(), String> = update_settings(&path, |settings| {
        settings.general.language = "en".to_owned();
        settings.audio.sample_rate = Some(44100);
        Err("validation error during staging".to_string())
    });
    assert!(abort_res.is_err());

    // Verify original remains untouched
    let after_abort = load_settings(&path).unwrap();
    assert_eq!(after_abort.general.language, "ja");
    assert_eq!(after_abort.audio.sample_rate, Some(96000));

    // Case B: Filesystem failure during temp staging (read-only parent directory on Unix)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // Create a subfolder to test read-only directory staging failure
        let sub_dir = dir.path().join("readonly_dir");
        fs::create_dir_all(&sub_dir).unwrap();
        let ro_path = sub_dir.join("settings.json");
        save_settings(&ro_path, &original).expect("save in sub_dir failed");

        // Make sub_dir read-only (0o555: r-xr-xr-x, no write permissions)
        let ro_perms = fs::Permissions::from_mode(0o555);
        fs::set_permissions(&sub_dir, ro_perms).unwrap();

        // Attempting to save or update should fail because temporary staging file cannot be created
        let ro_update_res: Result<(), String> = update_settings(&ro_path, |settings| {
            settings.general.language = "de".to_owned();
            Ok(())
        });
        assert!(
            ro_update_res.is_err(),
            "should fail to stage temp file in read-only directory"
        );

        // Restore permissions so we can read and tempdir cleanup succeeds
        let rw_perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(&sub_dir, rw_perms).unwrap();

        // Verify the original settings file inside read-only dir remained intact
        let ro_loaded = load_settings(&ro_path).unwrap();
        assert_eq!(ro_loaded.general.language, "ja");
        assert_eq!(ro_loaded.audio.sample_rate, Some(96000));
    }

    // Case C: Orphaned temporary files do not corrupt or alter original settings
    let dummy_tmp = dir.path().join(".settings.json.tmp.garbage123");
    fs::write(&dummy_tmp, b"corrupted garbage staging data").unwrap();

    let loaded_with_orphan = load_settings(&path).unwrap();
    assert_eq!(loaded_with_orphan.general.language, "ja");

    // Updating settings proceeds cleanly and replaces atomically without being affected by orphans
    update_settings(&path, |settings| {
        settings.general.language = "es".to_owned();
        Ok(())
    })
    .unwrap();

    let updated = load_settings(&path).unwrap();
    assert_eq!(updated.general.language, "es");
    assert_eq!(updated.audio.sample_rate, Some(96000));
}

#[test]
fn corrupt_settings_file_is_never_overwritten_with_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");

    let broken_json = "{\n  \"general\": { \"language\": \"ja\", broken syntax ...";
    fs::write(&path, broken_json.as_bytes()).unwrap();

    // Calling load_settings directly must fail
    assert!(load_settings(&path).is_err());

    // Calling update_settings must fail early without wiping the file
    let update_res: Result<(), String> = update_settings(&path, |settings| {
        settings.general.language = "en".to_owned();
        Ok(())
    });
    assert!(update_res.is_err());

    // Ensure raw disk content was not replaced by default settings
    let content = fs::read_to_string(&path).unwrap();
    assert_eq!(content, broken_json);
}

#[test]
fn stale_panel_save_preserves_sections_owned_by_other_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut requested = AppSettings::default();
    requested.general.language = "ja".into();
    requested.audio.sample_rate = Some(96000);
    requested.ai.cloud_consent = true;
    update_settings(&path, |current| {
        current.library.loop_folders.push("/loop/library".into());
        current.plugins.disabled.push("vst3:disabled-plugin".into());
        current.recent_projects.push(RecentProject {
            path: "/project".into(),
            name: "Recent".into(),
            last_opened_unix: 1,
        });
        Ok(())
    })
    .unwrap();
    float_desktop::settings::update_panel_settings(&path, &requested).unwrap();
    let current = load_settings(&path).unwrap();
    assert_eq!(current.general, requested.general);
    assert_eq!(current.audio, requested.audio);
    assert_eq!(current.ai, requested.ai);
    assert_eq!(
        current.library.loop_folders,
        vec![PathBuf::from("/loop/library")]
    );
    assert_eq!(current.plugins.disabled, vec!["vst3:disabled-plugin"]);
    assert_eq!(current.recent_projects.len(), 1);
}
