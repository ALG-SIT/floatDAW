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
            app_handle: None,
        },
    )
    .unwrap();
    test(&booted.facade, &server.context(), &config_dir);
    drop(server);
    runtime.shutdown().unwrap();
}

#[test]
fn remote_duplicate_tracks_accepts_canonical_snake_case() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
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
        let result = dispatch(
            ctx,
            "duplicate_tracks",
            &json!({
                "track_ids":[id], "base_revision":before.revision
            }),
        )
        .unwrap();
        assert_eq!(result["revision"], before.revision + 1);
        assert_eq!(facade.query_state().unwrap().tracks.len(), 2);
        let description = dispatch(ctx, "describe", &json!({})).unwrap();
        assert_eq!(
            description["params"]["duplicate_tracks"],
            json!(["track_ids", "base_revision"])
        );
    });
}

#[test]
fn remote_duplicate_tracks_aliases_are_compatible_but_unambiguous_and_strict() {
    use float_desktop::automation::dispatch;
    use serde_json::{Value, json};
    headless_rpc(|facade, ctx| {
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
        assert_eq!(facade.query_state().unwrap().tracks.len(), 3);
    });
}

#[test]
fn remote_destructive_rpc_requires_a_boolean_decision_and_false_does_not_apply() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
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
        let original = json!({"batch":{"label":"Delete Original","commands":[
            {"kind":"delete_track","payload":{"track":id}}
        ]},"base_revision":revision});
        assert!(dispatch(ctx, "confirm_destructive", &original).is_err());
        for approve in [json!(null), json!("true"), json!(1), json!({}), json!([])] {
            let mut params = original.clone();
            params["approve"] = approve;
            assert!(dispatch(ctx, "confirm_destructive", &params).is_err());
            assert_eq!(facade.revision().unwrap(), revision);
            assert_eq!(facade.query_state().unwrap().tracks.len(), 1);
        }
        let mut params = original;
        params["approve"] = json!(false);
        assert_eq!(
            dispatch(ctx, "confirm_destructive", &params).unwrap(),
            json!(null)
        );
        assert_eq!(facade.revision().unwrap(), revision);
        assert_eq!(facade.query_state().unwrap().tracks.len(), 1);
        params["approve"] = json!(true);
        params["base_revision"] = json!(revision - 1);
        assert!(dispatch(ctx, "confirm_destructive", &params).is_err());
        assert_eq!(facade.revision().unwrap(), revision);
        params["base_revision"] = json!(revision);
        dispatch(ctx, "confirm_destructive", &params).unwrap();
        assert_eq!(facade.query_state().unwrap().tracks.len(), 0);
        assert!(dispatch(ctx, "confirm_destructive", &params).is_err());
    });
}

#[test]
fn remote_history_approval_is_boolean_and_revision_bound() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    for method in ["undo", "redo"] {
        headless_rpc(|facade, ctx| {
            let id = uuid::Uuid::new_v4();
            dispatch(
                ctx,
                "apply_batch",
                &json!({"batch":{"label":"Original", "commands":[
                    {"kind":"add_track","payload":{"id":id,"kind":"audio","name":"Original"}}
                ]}}),
            )
            .unwrap();
            if method == "redo" {
                dispatch(ctx, "confirm_destructive", &json!({"approve":true,
                    "base_revision":facade.revision().unwrap(),
                    "batch":{"label":"Delete Original","commands":[{"kind":"delete_track","payload":{"track":id}}]}
                })).unwrap();
                dispatch(ctx, "undo", &json!({"approve":true})).unwrap();
            }
            let revision = facade.revision().unwrap();
            let before = serde_json::to_value(facade.query_state().unwrap()).unwrap();
            for params in [json!({}), json!({"approve":false,"base_revision":revision})] {
                let error = dispatch(ctx, method, &params).unwrap_err();
                assert!(
                    error.message.starts_with("confirmation is required for "),
                    "{error:?}"
                );
                assert_eq!(facade.revision().unwrap(), revision);
            }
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
            dispatch(
                ctx,
                method,
                &json!({"approve":true,"base_revision":revision}),
            )
            .unwrap();
            assert_eq!(facade.revision().unwrap(), revision + 1);
            assert_eq!(facade.query_state().unwrap().tracks.len(), 0);
            assert!(
                dispatch(
                    ctx,
                    method,
                    &json!({"approve":true,"base_revision":revision})
                )
                .is_err()
            );
        });
    }
}
