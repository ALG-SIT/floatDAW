//! Remote browser and headless RPC argument and approval regressions.

fn headless_rpc(
    test: impl FnOnce(&float_desktop::DesktopFacade, &float_desktop::automation::AutomationContext),
) {
    headless_rpc_with_config(|facade, context, _config_dir| test(facade, context));
}

fn headless_rpc_with_config(
    test: impl FnOnce(
        &float_desktop::DesktopFacade,
        &float_desktop::automation::AutomationContext,
        &std::path::Path,
    ),
) {
    use float_desktop::automation::{AutomationConfig, AutomationServer};
    use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("rpc.floatproj");
    let config_dir = directory.path().join("config");
    let booted = boot_runtime(
        &BootOptions {
            project_dir: project.clone(),
            force_new: true,
            app_version: "test".into(),
            config_dir: config_dir.clone(),
            work_root: directory.path().join("work"),
            audio: float_desktop::AudioMode::Null,
            plugin_catalog: None,
        },
        &NonInteractivePrompter::default(),
    )
    .unwrap();
    let runtime = std::sync::Arc::new(booted.runtime);
    let server = AutomationServer::start(
        runtime.clone(),
        Default::default(),
        AutomationConfig {
            dir: project.join(".floatdaw"),
            http_port: Some(0),
            project_dir: project,
            config_dir: config_dir.clone(),
            mirror_sink: None,
            editor_windows: None,
        },
    )
    .unwrap();
    test(&booted.facade, &server.context(), &config_dir);
    drop(server);
    runtime.shutdown().unwrap();
}

fn wait_for_null_output(facade: &float_desktop::DesktopFacade) {
    let status = facade.backend_status();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while status.lock().unwrap().actual_buffer_size.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "null output did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn input_period_apply_applies_previously_saved_output() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|facade, ctx| {
        wait_for_null_output(facade);
        let status = facade.backend_status();
        assert_eq!(status.lock().unwrap().actual_buffer_size, Some(256));
        let mut settings = dispatch(ctx, "get_app_settings", &json!({})).unwrap();
        settings["audio"]["buffer_size"] = json!(128);
        dispatch(
            ctx,
            "set_app_settings",
            &json!({"settings": settings, "apply_audio": false}),
        )
        .unwrap();
        assert_eq!(status.lock().unwrap().actual_buffer_size, Some(256));

        let mut saved = dispatch(ctx, "get_app_settings", &json!({})).unwrap();
        assert_eq!(saved["audio"]["buffer_size"], 128);
        saved["audio"]["input_period_frames"] = json!(512);
        dispatch(
            ctx,
            "set_app_settings",
            &json!({"settings": saved, "apply_audio": true}),
        )
        .unwrap();
        assert_eq!(status.lock().unwrap().actual_buffer_size, Some(128));
        assert_eq!(
            dispatch(ctx, "get_app_settings", &json!({})).unwrap(),
            saved
        );
    });
}

#[test]
fn input_period_apply_leaves_matching_live_output_running() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|facade, ctx| {
        wait_for_null_output(facade);
        let status = facade.backend_status();
        // A null-host reconfiguration would replace the status detail.
        let detail = "running without reinitialization";
        status.lock().unwrap().detail = detail.to_owned();
        let mut settings = dispatch(ctx, "get_app_settings", &json!({})).unwrap();
        settings["audio"]["input_period_frames"] = json!(1024);
        dispatch(
            ctx,
            "set_app_settings",
            &json!({"settings": settings, "apply_audio": true}),
        )
        .unwrap();
        assert_eq!(status.lock().unwrap().detail, detail);
        assert_eq!(
            dispatch(ctx, "get_app_settings", &json!({})).unwrap(),
            settings
        );
    });
}

#[test]
fn input_period_apply_explicitly_reapplies_output_if_period_is_unchanged() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|facade, ctx| {
        wait_for_null_output(facade);
        let status = facade.backend_status();
        let original_detail = status.lock().unwrap().detail.clone();
        status.lock().unwrap().detail = "not reconfigured yet".to_owned();
        let settings = dispatch(ctx, "get_app_settings", &json!({})).unwrap();
        dispatch(
            ctx,
            "set_app_settings",
            &json!({"settings": settings, "apply_audio": true}),
        )
        .unwrap();
        assert_eq!(status.lock().unwrap().detail, original_detail);
    });
}

// Music exposes its routing Master in the same track list as user tracks.
fn initial_music_master(facade: &float_desktop::DesktopFacade) -> (float_core::TrackId, u64) {
    let state = facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), 1);
    assert_eq!(state.tracks[0].kind, float_core::TrackKind::Master);
    assert!(state.history.is_empty());
    (state.tracks[0].track_id, state.revision)
}

fn assert_user_tracks(
    facade: &float_desktop::DesktopFacade,
    master: float_core::TrackId,
    original: uuid::Uuid,
    expected: usize,
) {
    let state = facade.query_state().unwrap();
    assert_eq!(state.tracks.len(), 1 + expected, "Master plus user tracks");
    assert_eq!(
        state
            .tracks
            .iter()
            .filter(|track| track.kind == float_core::TrackKind::Master)
            .map(|track| track.track_id)
            .collect::<Vec<_>>(),
        vec![master],
    );
    let users: Vec<_> = state
        .tracks
        .iter()
        .filter(|track| track.track_id != master)
        .collect();
    assert!(
        users
            .iter()
            .all(|track| track.kind == float_core::TrackKind::Audio)
    );
    assert_eq!(
        users
            .iter()
            .filter(|track| track.track_id.as_uuid() == original)
            .count(),
        usize::from(expected > 0)
    );
    let ids: std::collections::HashSet<_> =
        state.tracks.iter().map(|track| track.track_id).collect();
    assert_eq!(
        ids.len(),
        state.tracks.len(),
        "duplication must issue fresh IDs"
    );
}

#[test]
fn remote_duplicate_tracks_accepts_canonical_snake_case() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let (master, initial_revision) = initial_music_master(facade);
        let id = uuid::Uuid::new_v4();
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Original", "commands":[
                {"kind":"add_track","payload":{"id":id,"kind":"audio","name":"Original"}}
            ]}}),
        )
        .unwrap();
        let before = facade.query_state().unwrap();
        assert_eq!(before.revision, initial_revision + 1);
        let result = dispatch(
            ctx,
            "duplicate_tracks",
            &json!({
                "track_ids":[id], "base_revision":before.revision
            }),
        )
        .unwrap();
        assert_eq!(result["revision"], before.revision + 1);
        assert_user_tracks(facade, master, id, 2);
        let description = dispatch(ctx, "describe", &json!({})).unwrap();
        assert_eq!(
            description["params"]["duplicate_tracks"],
            json!(["track_ids", "base_revision", "include_clips?"])
        );
    });
}

#[test]
fn remote_duplicate_tracks_aliases_are_compatible_but_unambiguous_and_strict() {
    use float_desktop::automation::dispatch;
    use serde_json::{Value, json};
    headless_rpc(|facade, ctx| {
        let (master, initial_revision) = initial_music_master(facade);
        let id = uuid::Uuid::new_v4();
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Original", "commands":[
                {"kind":"add_track","payload":{"id":id,"kind":"audio","name":"Original"}}
            ]}}),
        )
        .unwrap();
        let before = facade.query_state().unwrap();
        assert_eq!(before.revision, initial_revision + 1);
        let revision = before.revision;
        let mut invalid = vec![
            json!({"track_ids":[uuid::Uuid::new_v4()],"trackIds":[id],"base_revision":revision}),
            json!({"track_ids":[id],"base_revision":revision+1,"baseRevision":revision}),
            json!({"track_ids":[id]}),
            json!({"base_revision":revision}),
        ];
        for bad_revision in [
            Value::Null,
            json!("1"),
            json!(-1),
            json!(1.5),
            json!(1.0),
            json!(true),
            serde_json::from_str("18446744073709551616").unwrap(),
        ] {
            invalid.push(json!({"track_ids":[id],"base_revision":bad_revision}));
            invalid.push(json!({"trackIds":[id],"baseRevision":bad_revision}));
        }
        for params in invalid {
            assert!(
                dispatch(ctx, "duplicate_tracks", &params).is_err(),
                "{params}"
            );
            assert_eq!(
                serde_json::to_value(facade.query_state().unwrap()).unwrap()["tracks"],
                serde_json::to_value(&before).unwrap()["tracks"]
            );
            assert_eq!(facade.revision().unwrap(), revision);
        }
        dispatch(
            ctx,
            "duplicate_tracks",
            &json!({"trackIds":[id],"baseRevision":revision}),
        )
        .unwrap();
        let revision = facade.revision().unwrap();
        // Identical JSON values in both spellings are accepted; conflicting values never choose a winner.
        dispatch(
            ctx,
            "duplicate_tracks",
            &json!({
                "track_ids":[id],"trackIds":[id],"base_revision":revision,"baseRevision":revision
            }),
        )
        .unwrap();
        assert_user_tracks(facade, master, id, 3);
    });
}

#[test]
fn remote_destructive_rpc_requires_a_boolean_decision_and_false_does_not_apply() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let (master, initial_revision) = initial_music_master(facade);
        let id = uuid::Uuid::new_v4();
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Original", "commands":[
                {"kind":"add_track","payload":{"id":id,"kind":"audio","name":"Original"}}
            ]}}),
        )
        .unwrap();
        let revision = facade.revision().unwrap();
        assert_eq!(revision, initial_revision + 1);
        let original = json!({"batch":{"label":"Delete Original","commands":[
            {"kind":"delete_track","payload":{"track":id}}
        ]},"base_revision":revision});
        assert!(dispatch(ctx, "confirm_destructive", &original).is_err());
        for approve in [json!(null), json!("true"), json!(1), json!({}), json!([])] {
            let mut params = original.clone();
            params["approve"] = approve;
            assert!(dispatch(ctx, "confirm_destructive", &params).is_err());
            assert_eq!(facade.revision().unwrap(), revision);
            assert_user_tracks(facade, master, id, 1);
        }
        let mut params = original;
        params["approve"] = json!(false);
        assert_eq!(
            dispatch(ctx, "confirm_destructive", &params).unwrap(),
            json!(null)
        );
        assert_eq!(facade.revision().unwrap(), revision);
        assert_user_tracks(facade, master, id, 1);
        params["approve"] = json!(true);
        assert!(dispatch(ctx, "confirm_destructive", &params).is_err());
        assert_eq!(facade.revision().unwrap(), revision);
        assert_user_tracks(facade, master, id, 1);
        let mut direct = json!({"batch":params["batch"], "base_revision": revision - 1});
        let error = dispatch(ctx, "apply_batch", &direct).unwrap_err();
        assert!(error.message.contains("revision"), "{error:?}");
        assert_eq!(facade.revision().unwrap(), revision);
        direct["base_revision"] = json!(revision);
        dispatch(ctx, "apply_batch", &direct).unwrap();
        assert_user_tracks(facade, master, id, 0);
        assert!(dispatch(ctx, "apply_batch", &direct).is_err());
    });
}

#[test]
fn remote_confirmation_requires_revision_before_classifying_batch() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let revision = facade.revision().unwrap();
        for approve in [true, false] {
            let params = json!({"batch":{"label":"Edit", "commands":[
                {"kind":"delete_track", "payload":{"track":uuid::Uuid::new_v4()}}
            ]}, "approve":approve});
            let error = dispatch(ctx, "confirm_destructive", &params).unwrap_err();
            assert!(error.message.contains("base_revision"), "{error:?}");
            assert_eq!(facade.revision().unwrap(), revision);
        }
    });
}

#[test]
fn remote_history_moves_need_no_approval_and_remain_revision_bound() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    for method in ["undo", "redo"] {
        headless_rpc(|facade, ctx| {
            let (master, initial_revision) = initial_music_master(facade);
            let id = uuid::Uuid::new_v4();
            dispatch(
                ctx,
                "apply_batch",
                &json!({"batch":{"label":"Original", "commands":[
                    {"kind":"add_track","payload":{"id":id,"kind":"audio","name":"Original"}}
                ]}}),
            )
            .unwrap();
            assert_eq!(facade.revision().unwrap(), initial_revision + 1);
            if method == "redo" {
                dispatch(ctx, "apply_batch", &json!({
                    "base_revision":facade.revision().unwrap(),
                    "batch":{"label":"Delete Original","commands":[{"kind":"delete_track","payload":{"track":id}}]}
                })).unwrap();
                dispatch(ctx, "undo", &json!({})).unwrap();
            }
            let revision = facade.revision().unwrap();
            let before = serde_json::to_value(facade.query_state().unwrap()).unwrap();
            for approve in [json!(null), json!("true"), json!(1), json!({}), json!([])] {
                let error = dispatch(
                    ctx,
                    method,
                    &json!({"approve":approve,"base_revision":revision}),
                )
                .unwrap_err();
                assert!(
                    error.message.contains("invalid param \"approve\""),
                    "{error:?}"
                );
                assert_eq!(facade.revision().unwrap(), revision);
            }
            for bad_revision in [json!(null), json!("1"), json!(-1), json!(1.5), json!(1.0)] {
                let error = dispatch(
                    ctx,
                    method,
                    &json!({"approve":true,"base_revision":bad_revision}),
                )
                .unwrap_err();
                assert!(
                    error.message.contains("invalid param \"base_revision\""),
                    "{error:?}"
                );
                assert_eq!(facade.revision().unwrap(), revision);
            }
            let error = dispatch(
                ctx,
                method,
                &json!({"approve":true,"base_revision":revision-1}),
            )
            .unwrap_err();
            assert!(error.message.contains("revision"), "{error:?}");
            assert_eq!(facade.revision().unwrap(), revision);
            assert_eq!(
                serde_json::to_value(facade.query_state().unwrap()).unwrap()["tracks"],
                before["tracks"]
            );
            dispatch(ctx, method, &json!({"base_revision":revision})).unwrap();
            assert_eq!(facade.revision().unwrap(), revision + 1);
            assert_user_tracks(facade, master, id, 0);
            assert!(dispatch(ctx, method, &json!({"base_revision":revision})).is_err());
        });
    }
}

#[cfg(target_os = "macos")]
fn history_approval_requires_revision_with_live_au(method: &str, test: &str) {
    use float_desktop::{TransportAction, automation::dispatch};
    use serde_json::json;
    const MARKER: &str = "FLOAT_RPC_LEGACY_AU_HISTORY_CHILD";
    if std::env::var(MARKER).as_deref() != Ok(test) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env(MARKER, test)
            .env("FLOAT_MUSIC_MAKING_ENGINE", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
        return;
    }
    headless_rpc(|facade, ctx| {
        let track = uuid::Uuid::new_v4();
        let instance = uuid::Uuid::new_v4();
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"AU track", "commands":[
            {"kind":"add_track","payload":{"id":track,"kind":"audio","name":"AU"}},
            {"kind":"insert_effect","payload":{"track":track,"instance":instance,"plugin_id":"au:aufx:lpas:appl","at":0}}
        ]}})).unwrap();
        if method == "redo" {
            dispatch(
                ctx,
                "apply_batch",
                &json!({"batch":{"label":"Remove AU track", "commands":[
                    {"kind":"delete_track","payload":{"track":track}}
                ]}}),
            )
            .unwrap();
            dispatch(ctx, "undo", &json!({})).unwrap();
        }
        assert!(
            facade
                .native_plugin_editor(float_core::InstanceId::from_uuid(instance))
                .unwrap()
                .is_some(),
            "expected live AU"
        );
        facade.transport_control(TransportAction::Play).unwrap();
        let revision = facade.revision().unwrap();
        let before = serde_json::to_value(facade.query_state().unwrap()).unwrap();
        let error = dispatch(ctx, method, &json!({"base_revision":revision})).unwrap_err();
        assert!(error.message.contains("confirmation"), "{error:?}");
        let error = serde_json::to_value(error).unwrap();
        assert_eq!(error["code"], "confirmation_required");
        assert!(
            error["unavailable_plugins"][0]
                .as_str()
                .unwrap()
                .contains("aufx:lpas:appl")
        );
        let error = dispatch(ctx, method, &json!({"approve":true})).unwrap_err();
        assert!(
            error.message.contains("missing param \"base_revision\""),
            "{error:?}"
        );
        assert!(
            dispatch(
                ctx,
                method,
                &json!({"approve":true,"base_revision":revision-1})
            )
            .is_err()
        );
        let after = serde_json::to_value(facade.query_state().unwrap()).unwrap();
        for field in ["revision", "history", "tracks"] {
            assert_eq!(before[field], after[field], "{field}");
        }
        dispatch(
            ctx,
            method,
            &json!({"approve":true,"base_revision":revision}),
        )
        .unwrap();
        assert_eq!(facade.revision().unwrap(), revision + 1);
        assert!(
            dispatch(
                ctx,
                method,
                &json!({"approve":true,"base_revision":revision})
            )
            .is_err()
        );
        assert_eq!(facade.revision().unwrap(), revision + 1);
    });
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
fn review2_undo_approval_requires_its_revision() {
    history_approval_requires_revision_with_live_au(
        "undo",
        "review2_undo_approval_requires_its_revision",
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
fn review2_redo_approval_requires_its_revision() {
    history_approval_requires_revision_with_live_au(
        "redo",
        "review2_redo_approval_requires_its_revision",
    );
}

/// `t<epoch>x<generation>`: the generation counter shows whether a registration was issued at all.
fn ticket_generation(ticket: &str) -> u64 {
    let (_, generation) = ticket.rsplit_once('x').expect("ticket shape");
    u64::from_str_radix(generation, 16).expect("hex generation")
}

fn rpc_register(
    ctx: &float_desktop::automation::AutomationContext,
    source: &str,
) -> Result<String, float_desktop::automation::RpcError> {
    float_desktop::automation::dispatch(
        ctx,
        "transport_register",
        &serde_json::json!({"source": source}),
    )
    .map(|ticket| ticket.as_str().expect("ticket string").to_owned())
}

fn rpc_toggle(
    ctx: &float_desktop::automation::AutomationContext,
    source: &str,
    request_id: &str,
) -> Result<serde_json::Value, float_desktop::automation::RpcError> {
    float_desktop::automation::dispatch(
        ctx,
        "transport_toggle",
        &serde_json::json!({"source": source, "request_id": request_id}),
    )
}

fn rpc_release(
    ctx: &float_desktop::automation::AutomationContext,
    source: &str,
    ticket: &str,
) -> Result<serde_json::Value, float_desktop::automation::RpcError> {
    float_desktop::automation::dispatch(
        ctx,
        "transport_release",
        &serde_json::json!({"source": source, "ticket": ticket}),
    )
}

fn playing(facade: &float_desktop::DesktopFacade) -> bool {
    serde_json::to_value(facade.query_state().unwrap()).unwrap()["transport"]["playing"]
        .as_bool()
        .expect("transport.playing")
}

#[test]
fn automation_main_registration_does_not_retire_the_main_window_ticket() {
    headless_rpc(|facade, ctx| {
        let ticket = facade.transport_register("main").unwrap();
        let id = format!("{ticket}:1");
        let committed = facade.transport_toggle("main", &id).unwrap();
        let playing_after_commit = playing(facade);
        assert!(committed.playing && playing_after_commit);

        // The UI never saw the ACK. An automation client now names itself `main`.
        rpc_register(ctx, "main").unwrap();

        let replayed = facade
            .transport_toggle("main", &id)
            .expect("the committed press must stay replayable for the UI retry");
        assert_eq!(replayed.playing, committed.playing);
        assert_eq!(playing(facade), playing_after_commit, "extra toggle: 0");
    });
}

#[test]
fn automation_sources_never_interfere_with_window_and_native_owners() {
    headless_rpc(|facade, ctx| {
        let reserved = [
            "main".to_owned(),
            "native:0123456789abcdef".to_owned(),
            format!("plugin-editor-{}", uuid::Uuid::new_v4()),
        ];
        for raw in &reserved {
            let owner = facade.transport_register(raw).unwrap();
            let guest = rpc_register(ctx, raw).unwrap();
            assert_ne!(owner, guest);

            // The automation ticket works through the dispatcher and not under the owner's name.
            assert!(rpc_toggle(ctx, raw, &format!("{guest}:1")).is_ok());
            assert!(facade.transport_toggle(raw, &format!("{guest}:2")).is_err());
            // The owner's ticket is untouched and unusable through the automation namespace.
            assert!(rpc_toggle(ctx, raw, &format!("{owner}:1")).is_err());
            assert!(rpc_release(ctx, raw, &owner).is_err());
            assert!(facade.transport_toggle(raw, &format!("{owner}:1")).is_ok());

            rpc_release(ctx, raw, &guest).unwrap();
            assert!(rpc_toggle(ctx, raw, &format!("{guest}:3")).is_err());
            assert!(facade.transport_toggle(raw, &format!("{owner}:2")).is_ok());
            facade.transport_release(raw, &owner).unwrap();
        }
    });
}

#[test]
fn automation_transport_register_toggle_retry_release() {
    headless_rpc(|facade, ctx| {
        let ticket = rpc_register(ctx, "agent-a").unwrap();
        let id = format!("{ticket}:1");
        let first = rpc_toggle(ctx, "agent-a", &id).unwrap();
        assert_eq!(first["playing"], true);
        let retry = rpc_toggle(ctx, "agent-a", &id).unwrap();
        assert_eq!(retry, first);
        assert!(playing(facade));
        let next = rpc_toggle(ctx, "agent-a", &format!("{ticket}:2")).unwrap();
        assert_eq!(next["playing"], false);

        // Another automation source cannot use, release, or retire the ticket.
        let other = rpc_register(ctx, "agent-b").unwrap();
        assert!(rpc_toggle(ctx, "agent-b", &format!("{ticket}:3")).is_err());
        assert!(rpc_release(ctx, "agent-b", &ticket).is_err());
        assert!(rpc_toggle(ctx, "agent-a", &format!("{other}:1")).is_err());
        assert_eq!(
            rpc_toggle(ctx, "agent-a", &format!("{ticket}:2")).unwrap(),
            next
        );
        assert!(!playing(facade));

        rpc_release(ctx, "agent-a", &ticket).unwrap();
        assert!(rpc_toggle(ctx, "agent-a", &format!("{ticket}:3")).is_err());
        assert!(rpc_release(ctx, "agent-a", &ticket).is_err());
        assert!(!playing(facade));
    });
}

#[test]
fn automation_source_bounds_leave_the_ledger_unchanged() {
    headless_rpc(|facade, ctx| {
        // 128 bytes total minus the `automation:` prefix.
        let longest = "s".repeat(117);
        let baseline = rpc_register(ctx, "probe").unwrap();
        let before = ticket_generation(&baseline);

        for bad in [String::new(), "s".repeat(118), "s".repeat(200_000)] {
            assert!(
                rpc_register(ctx, &bad).is_err(),
                "register len {}",
                bad.len()
            );
            assert!(rpc_toggle(ctx, &bad, &format!("{baseline}:1")).is_err());
            assert!(rpc_release(ctx, &bad, &baseline).is_err());
        }
        assert!(
            !playing(facade),
            "a rejected toggle must not move the transport"
        );
        for params in [
            serde_json::json!({}),
            serde_json::json!({"source": 7}),
            serde_json::json!({"source": null}),
        ] {
            assert!(
                float_desktop::automation::dispatch(ctx, "transport_register", &params).is_err()
            );
        }

        let max = rpc_register(ctx, &longest).unwrap();
        assert_eq!(
            ticket_generation(&max),
            before + 1,
            "rejections issue nothing"
        );
        assert_eq!(
            rpc_toggle(ctx, &longest, &format!("{max}:1")).unwrap()["playing"],
            true
        );
        rpc_release(ctx, &longest, &max).unwrap();
        // The probe ticket survived every rejected request.
        assert!(rpc_toggle(ctx, "probe", &format!("{baseline}:1")).is_ok());
        // An already prefixed name is prefixed again and keeps its own namespace.
        let twice = rpc_register(ctx, "automation:probe").unwrap();
        assert!(rpc_toggle(ctx, "probe", &format!("{twice}:1")).is_err());
        assert!(rpc_toggle(ctx, "automation:probe", &format!("{twice}:1")).is_ok());
    });
}
