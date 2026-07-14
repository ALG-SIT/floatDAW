//! Deny-by-default custom-command ACL consistency test.

use std::collections::BTreeSet;

const EXPECTED_COMMANDS: &[&str] = &[
    "apply_batch",
    "preview_track_param",
    "query_state",
    "reinstantiate_plugins",
    "subscribe_events",
    "import_media",
    "import_media_to_track",
    "import_media_new_track",
    "pick_audio_file",
    "save_project",
    "resolve_missing_media",
    "relink_missing_media",
    "query_peaks",
    "query_peaks_with_coverage",
    "query_track_meters",
    "query_master_meter",
    "query_gain_reduction_meters",
    "query_master_spectrum",
    "wait_until_ready",
    "transport_control",
    "list_drafts",
    "semantic_summary",
    "render_preview",
    "compare_preview",
    "clean_drafts",
    "get_parameter_metadata",
    "adopt_draft",
    "reject_draft",
    "undo",
    "redo",
    "confirm_destructive",
    "apply_internal_arrangement_batch",
    "approve_http_grant",
    "list_http_grants",
    "revoke_http_grant",
    "refine_draft",
    "set_metronome",
    "export_audio",
    "consolidate_clips",
    "recording_inputs",
    "arm_recording",
    "start_recording",
    "stop_recording",
    "get_app_settings",
    "set_app_settings",
    "output_devices",
];

#[test]
fn registered_commands_permissions_and_main_capability_match() {
    let lib_source = include_str!("../src/lib.rs");
    let handler = lib_source
        .split("tauri::generate_handler![")
        .nth(1)
        .and_then(|tail| tail.split("])").next())
        .expect("invoke handler block");
    let registered: BTreeSet<_> = handler
        .lines()
        .filter_map(|line| line.trim().strip_prefix("commands::"))
        .map(|line| line.trim_end_matches(','))
        .collect();
    let expected: BTreeSet<_> = EXPECTED_COMMANDS.iter().copied().collect();
    assert_eq!(registered, expected);

    let permissions: toml::Value =
        toml::from_str(include_str!("../permissions/desktop-commands.toml")).unwrap();
    let allowed: BTreeSet<_> = permissions["permission"]
        .as_array()
        .unwrap()
        .iter()
        .map(|permission| {
            permission["commands"]["allow"]
                .as_array()
                .unwrap()
                .first()
                .unwrap()
                .as_str()
                .unwrap()
        })
        .collect();
    assert_eq!(allowed, expected);

    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
    assert_eq!(capability["windows"], serde_json::json!(["main"]));
    let capability_permissions: BTreeSet<_> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|permission| permission.as_str())
        .filter_map(|permission| permission.strip_prefix("allow-"))
        .collect();
    let expected_permissions: BTreeSet<_> = EXPECTED_COMMANDS
        .iter()
        .map(|command| command.replace('_', "-"))
        .collect();
    let actual_permissions: BTreeSet<_> = capability_permissions
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(actual_permissions, expected_permissions);
}
