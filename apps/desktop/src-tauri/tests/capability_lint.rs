//! Deny-by-default custom-command ACL consistency test.

use std::collections::BTreeSet;

const EXPECTED_COMMANDS: &[&str] = &[
    "agent_call",
    "get_agent_tools",
    "apply_batch",
    "duplicate_tracks",
    "preview_track_param",
    "preview_automation_value",
    "query_state",
    "get_plugin_bus_layouts",
    "reinstantiate_plugins",
    "subscribe_events",
    "import_media",
    "import_media_to_track",
    "import_media_new_track",
    "cancel_import",
    "create_midi_clip",
    "pick_audio_file",
    "pick_import_files",
    "inspect_import_files",
    "apply_import_tempo",
    "import_midi_file",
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
    "get_startup_state",
    "choose_startup_project",
    "return_to_startup_hub",
    "get_recent_projects",
    "remove_recent_project",
    "list_project_templates",
    "create_startup_from_template",
    "create_project_from_template",
    "save_project_template",
    "get_project_storage",
    "convert_project_to_single_file",
    "open_plugin_editor",
    "close_plugin_editor",
    "open_musical_typing",
    "close_musical_typing",
    "musical_typing_input",
    "musical_typing_state",
    "transport_register",
    "transport_release",
    "transport_toggle",
    "get_plugin_editor_state",
    "get_audio_runtime_metrics",
    "get_plugin_editor_meters",
    "focus_drum_midi_clip",
    "preview_plugin_editor_parameter",
    "trigger_instrument_note",
    "load_instrument_sample",
    "load_factory_drum_kit",
    "load_factory_instrument",
    "clear_instrument_sample",
    "set_plugin_editor_parameter",
    "plugin_editor_setting",
    "set_plugin_editor_enabled",
    "set_plugin_editor_parameters",
    "get_plugin_catalog",
    "list_partner_memory",
    "review_partner_memory",
    "start_plugin_scan",
    "get_plugin_scan_status",
    "set_plugin_preferences",
    "transport_control",
    "list_drafts",
    "list_action_registry",
    "edit_draft_plan",
    "propose_ai_batch",
    "retry_draft",
    "cancel_draft",
    "semantic_summary",
    "render_preview",
    "analyze_project",
    "compare_preview",
    "get_preview_audio",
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
    "export_midi",
    "cancel_export",
    "consolidate_clips",
    "recording_inputs",
    "arm_recording",
    "start_recording",
    "stop_recording",
    "inject_midi",
    "get_app_settings",
    "app_update_status",
    "check_app_update",
    "download_app_update",
    "apply_app_update",
    "set_app_settings",
    "list_loop_library",
    "read_audio_preview",
    "search_loop_library",
    "inspect_loop_library_item",
    "refresh_loop_library_index",
    "get_loop_library_index_status",
    "reanalyze_loop_library",
    "get_loop_waveform",
    "get_embedding_model_status",
    "download_embedding_model",
    "add_loop_folder",
    "remove_loop_folder",
    "output_devices",
    "save_ai_secret",
    "delete_ai_secret",
    "has_ai_secret",
    "ai_secret_source",
    "save_jev_secret",
    "delete_jev_secret",
    "jev_secret_source",
    "chatgpt_plan_sign_in",
    "chatgpt_plan_cancel_sign_in",
    "chatgpt_plan_status",
    "chatgpt_plan_sign_out",
    "chatgpt_plan_acknowledge_welcome",
    "open_chatgpt_usage",
    "list_ai_models",
    "chat_ai",
    "acp_request",
    "refine_ai_draft",
    "test_ai_provider",
    "mcp_endpoint_info",
    "cancel_ai_request",
];

/// Diagnostic/test-only commands. Registered ONLY under the `e2e` feature; their
/// permissions live in the test config (tauri.test.conf.json), never in the
/// production capability (capabilities/main.json).
const DIAGNOSTIC_COMMANDS: &[&str] = &["ui_health_enabled", "frontend_log", "report_ui_health"];

/// Extracts the `commands::X` names from the Nth `generate_handler!` block.
fn handler_commands(lib_source: &str, block_index: usize) -> BTreeSet<&str> {
    let block = lib_source
        .split("tauri::generate_handler![")
        .nth(block_index + 1)
        .and_then(|tail| tail.split(']').next())
        .expect("invoke handler block");
    block
        .lines()
        .filter_map(|line| line.trim().strip_prefix("commands::"))
        .map(|line| line.trim_end_matches(','))
        .collect()
}

#[test]
fn registered_commands_permissions_and_main_capability_match() {
    let lib_source = include_str!("../src/lib.rs");
    let base_expected: BTreeSet<_> = EXPECTED_COMMANDS.iter().copied().collect();
    let e2e_expected: BTreeSet<_> = EXPECTED_COMMANDS
        .iter()
        .chain(DIAGNOSTIC_COMMANDS.iter())
        .copied()
        .collect();

    // Block 0 = base_invoke_handler (production), block 1 = e2e_invoke_handler.
    assert_eq!(
        handler_commands(lib_source, 0),
        base_expected,
        "production handler must be exactly the base commands"
    );
    assert_eq!(
        handler_commands(lib_source, 1),
        e2e_expected,
        "e2e handler must be base + diagnostic commands"
    );

    // The production capability grants EXACTLY the base commands (no diagnostics,
    // no wdio-webdriver).
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
    assert_eq!(capability["windows"], serde_json::json!(["main"]));
    let capability_permissions: BTreeSet<String> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|permission| permission.as_str())
        .filter_map(|permission| permission.strip_prefix("allow-"))
        .map(ToOwned::to_owned)
        .collect();
    let expected_capability: BTreeSet<String> = EXPECTED_COMMANDS
        .iter()
        .map(|command| command.replace('_', "-"))
        .collect();
    assert_eq!(capability_permissions, expected_capability);

    // Every registered command (base + diagnostics) has a permission definition
    // in the toml (the toml may also carry test-only permissions).
    let permissions: toml::Value =
        toml::from_str(include_str!("../permissions/desktop-commands.toml")).unwrap();
    let defined: BTreeSet<String> = permissions["permission"]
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
                .to_owned()
        })
        .collect();
    for command in EXPECTED_COMMANDS.iter().chain(DIAGNOSTIC_COMMANDS.iter()) {
        assert!(
            defined.contains(*command),
            "permission missing for command {command}"
        );
    }
}

#[test]
fn detached_editor_has_no_project_mutation_or_filesystem_capability() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/plugin-editor.json")).unwrap();
    assert_eq!(
        capability["windows"],
        serde_json::json!(["plugin-editor-*"])
    );
    let granted: BTreeSet<&str> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    let expected: BTreeSet<&str> = [
        "allow-get-plugin-editor-state",
        "allow-get-plugin-editor-meters",
        "allow-focus-drum-midi-clip",
        "allow-preview-plugin-editor-parameter",
        "allow-set-plugin-editor-parameter",
        "allow-plugin-editor-setting",
        "allow-set-plugin-editor-enabled",
        "allow-set-plugin-editor-parameters",
        // Auditioning a pad writes nothing, and the bundled kit and starter
        // instruments name no path: the detached editor still cannot reach an
        // arbitrary file, which is why `load_instrument_sample` is
        // deliberately absent here.
        "allow-trigger-instrument-note",
        "allow-load-factory-drum-kit",
        "allow-load-factory-instrument",
        "allow-clear-instrument-sample",
        "allow-open-plugin-editor",
        "allow-close-plugin-editor",
        "allow-get-app-settings",
        // Fixed-purpose: emits one event to `main`; no generic event-emit permission.
        "allow-transport-register",
        "allow-transport-release",
        "allow-transport-toggle",
    ]
    .into_iter()
    .collect();
    assert_eq!(granted, expected);
}

#[test]
fn musical_typing_window_only_relays_its_input() {
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../capabilities/musical-typing.json")).unwrap();
    assert_eq!(capability["windows"], serde_json::json!(["musical-typing"]));
    let granted: BTreeSet<&str> = capability["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    let expected: BTreeSet<&str> = [
        "core:event:allow-listen",
        "core:event:allow-unlisten",
        // Fixed-purpose: relays one typed input to `main`; no generic event-emit permission.
        "allow-musical-typing-input",
        "allow-get-app-settings",
    ]
    .into_iter()
    .collect();
    assert_eq!(granted, expected);
}
