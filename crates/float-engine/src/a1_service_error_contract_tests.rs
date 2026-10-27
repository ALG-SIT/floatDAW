//! Real export/cache boundary; no replacement renderer or production mapping.
use super::*;
use crate::graph::a1_error_contract_tests::{arm_start_fault, d1_fixture, iid};

fn config(output: &Path) -> ExportConfig {
    ExportConfig {
        output_path: output.to_owned(),
        target_hz: 48_000,
        bits_per_sample: 24,
        range_kind: "all".into(),
        is_stem: false,
        tail_seconds: 0.0,
    }
}

fn export(
    cache: &Mutex<Option<OfflineGraphCache>>,
    project: &Project,
    media: &PlaybackMedia,
    output: &Path,
    failed: Option<InstanceId>,
) -> Result<ExportRenderWarnings, EngineServiceError> {
    // render_export_graph calls its initial callback on the render thread,
    // before with_offline_graph prepares and starts the actual cached graph.
    let armed = std::cell::Cell::new(false);
    render_export_graph(
        cache,
        &GraphCompiler::new(),
        project,
        media,
        1,
        export_render_request(0, 512, 0).unwrap(),
        &config(output),
        output,
        0.0,
        1.0,
        None,
        None,
        &|progress| {
            if !armed.replace(true) {
                assert_eq!(progress.progress, 0.0);
                if let Some(failed) = failed {
                    arm_start_fault(failed);
                }
            }
        },
        &AtomicBool::new(false),
    )
}

fn service_exact_failure(failed: InstanceId) {
    let (project, media) = d1_fixture(float_core::TrackKind::Audio);
    let cache = Mutex::new(None);
    let reference_cache = Mutex::new(None);
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("a1.wav");
    let reference_output = dir.path().join("reference.wav");
    let healthy = export(&cache, &project, &media, &output, None).unwrap();
    assert!(healthy.readiness_notes.is_empty());
    let expected = std::fs::read(&output).unwrap();
    assert!(
        hound::WavReader::open(&output)
            .unwrap()
            .samples::<i32>()
            .any(|s| s.unwrap() != 0)
    );
    std::fs::remove_file(&output).unwrap();

    let failure = export(&cache, &project, &media, &output, Some(failed));
    assert!(
        !output.exists(),
        "service must remove failed partial output"
    );
    {
        let retained = cache.lock().unwrap();
        let entry = retained.as_ref().unwrap();
        assert!(
            entry.prepared.is_empty(),
            "hosted failure must not invent sandbox readiness"
        );
        assert!(
            entry.graph.warnings().is_empty(),
            "failure must not leave stale readiness/degrade warnings"
        );
    }
    // The same cache must recover on a fresh lifecycle, then match an
    // independently compiled healthy reference byte for byte.
    let followup = export(&cache, &project, &media, &output, None).unwrap();
    assert!(followup.readiness_notes.is_empty());
    assert!(followup.warnings.is_empty());
    export(&reference_cache, &project, &media, &reference_output, None).unwrap();
    assert_eq!(std::fs::read(&output).unwrap(), expected);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        std::fs::read(&reference_output).unwrap()
    );
    assert!(
        matches!(&failure, Err(EngineServiceError::OfflinePluginProcessingFailed(id)) if *id == failed),
        "service must preserve exact failed InstanceId: {:?}",
        failure.as_ref().err()
    );
}

#[test]
#[ignore = "requires same-WT selfCLAP"]
fn d1_service_second_member_error_cleanup_and_healthy_cache_followup() {
    service_exact_failure(iid(0xa1_102));
}
#[test]
#[ignore = "requires same-WT selfCLAP"]
fn d1_service_first_member_control_cleanup_and_healthy_cache_followup() {
    service_exact_failure(iid(0xa1_101));
}

#[test]
#[ignore = "requires same-WT selfCLAP"]
fn d1_service_cached_graph_checked_error_id() {
    let (project, media) = d1_fixture(float_core::TrackKind::Audio);
    let cache = Mutex::new(None);
    let render = |failed: Option<InstanceId>| {
        with_offline_graph(
            &cache,
            &GraphCompiler::new(),
            &project,
            &media,
            1,
            |graph| {
                graph.start_processing();
                if let Some(failed) = failed {
                    assert!(graph.test_set_hosted_member_started(failed, false));
                }
                let mut output = [0.75; 256];
                let result = graph
                    .render_offline_block_checked(0, &mut output)
                    .map_err(EngineServiceError::from);
                graph.stop_processing();
                if failed.is_some() {
                    assert!(output.iter().all(|s| *s == 0.0));
                }
                result
            },
        )
    };
    render(None).unwrap();
    let failure = render(Some(iid(0xa1_102)));
    render(None).unwrap();
    assert!(
        matches!(failure, Err(EngineServiceError::OfflinePluginProcessingFailed(id)) if id == iid(0xa1_102))
    );
}

fn port_relevance(stage_tap: bool, enabled: bool, mute: bool, relevant: bool) {
    let (project, media, selected, source, failed) =
        crate::graph::a1_error_contract_tests::port_fixture(stage_tap, enabled, mute);
    assert_eq!(
        crate::graph::track_reaches_output_target(
            &project,
            project.track(source).unwrap(),
            Some(selected)
        ),
        relevant
    );
    // The deterministic multibus helper intentionally has no Reset command.
    // Exercise its actual compiled render path, not service warmup/reset. The
    // independent service export/cache tests above cover service propagation.
    let compiler = GraphCompiler::new();
    let render = |fail: bool| {
        let graph = compiler.compile(&project, &media, 1).unwrap();
        let target = graph.output_index_for_track(selected).unwrap();
        assert!(
            graph
                .warnings()
                .iter()
                .all(|w| w.code != "plugin_bus_route_unavailable")
        );
        graph.start_processing();
        let mut output = vec![0.0; 512 * 2];
        graph
            .render_offline_block_checked_with_target(0, &mut output, Some(target))
            .map_err(EngineServiceError::from)
            .unwrap();
        assert!(output.iter().all(|s| s.is_finite()));
        assert!(
            output.iter().any(|s| s.abs() > 1.0e-6),
            "real healthy routed graph must sound"
        );
        if fail {
            if stage_tap {
                graph
                    .native_plugin_editor(failed)
                    .unwrap()
                    .chain
                    .mark_unhealthy();
            } else {
                assert!(graph.test_set_hosted_member_started(failed, false));
            }
        }
        output.fill(0.75);
        let result = graph
            .render_offline_block_checked_with_target(512, &mut output, Some(target))
            .map_err(EngineServiceError::from);
        graph.stop_processing();
        if result.is_err() {
            assert!(output.iter().all(|s| *s == 0.0));
        }
        result.map(|()| output)
    };
    let reference = render(false).unwrap();
    let result = render(true);
    if relevant {
        assert!(
            matches!(&result, Err(EngineServiceError::OfflinePluginProcessingFailed(id)) if *id == failed),
            "enabled route must preserve failure ID: {:?}",
            result.as_ref().err()
        );
    } else {
        let output = result.expect("disabled port route must ignore unrelated failing source");
        assert_eq!(
            output.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            reference.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
        );
    }
}
#[test]
#[ignore = "requires same-WT selfCLAP and plugin host"]
fn d2_enabled_sidechain_relevant() {
    port_relevance(false, true, false, true);
}
#[test]
#[ignore = "requires same-WT selfCLAP and plugin host"]
fn d2_disabled_sidechain_ignored() {
    port_relevance(false, false, false, false);
}
#[test]
#[ignore = "requires same-WT plugin host"]
fn d2_legacy_stage_tap_bypasses_source_mute() {
    port_relevance(true, true, true, true);
}
#[test]
#[ignore = "requires same-WT plugin host"]
fn d2_disabled_legacy_stage_tap_ignored() {
    port_relevance(true, false, true, false);
}
