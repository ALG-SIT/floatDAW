use super::*;

fn audit_render(
    graph: &CompiledGraph,
    timeline: u64,
    output: &mut [f32],
    events: Option<&mut crate::event::RtEventReceiver>,
    transport: TransportRenderContext,
    target: Option<usize>,
) -> Option<GraphRenderFailure> {
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(timeline, output, events, transport, target)
    });
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "callback allocation OR free"
    );
    result
}

#[test]
fn backpressured_offset63_retries_at_zero_in_32_frame_callback_before_following_control() {
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    // Only serialize the process-global test gate configuration/compilation seam.
    let gate_config = QUIESCENCE_FIXTURE_COMPILATION
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let reset = QuiescenceGateReset;
    let (project, media, selected) = quiescence_fixture();
    let graph = compile(&project, &media);
    SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    drop(reset);
    drop(gate_config);
    let _release_on_drop = QuiescenceGateRelease(&gate);
    let target = graph.output_index_for_track(selected).unwrap();
    let chain = chain(&graph);
    let (mut sender, mut receiver) = crate::event::event_queue(16);
    let mut held = [0.0; 128 * 2];
    assert_eq!(
        audit_render(
            &graph,
            384,
            &mut held,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    wait_until("actual helper entered gate", || gate.entered());
    let mut refused = [0.0; 64 * 2];
    assert_eq!(
        audit_render(
            &graph,
            512,
            &mut refused,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    for (sample_offset, value) in [(63, 0.5), (0, 0.25)] {
        sender
            .send(
                64,
                BlockEvent {
                    sample_offset,
                    event: RtEvent::SetPluginParam {
                        instance: instance(HELPER),
                        parameter: RtPluginParameter::Vst3ParamId(0),
                        value,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }
    assert_eq!(
        audit_render(
            &graph,
            576,
            &mut refused,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert_eq!(
        receiver.peek().unwrap().sample_offset,
        0,
        "blocked before actual enqueue"
    );
    assert_eq!(sender.available_slots(), 14);
    gate.release();
    wait_until("actual held job completed", || {
        chain.input_submission_completed_for_test()
    });
    wait_until("autonomous broker armed", || chain.recovery_ready());
    let mut output = [0.0; 32 * 2];
    assert_eq!(
        audit_render(
            &graph,
            640,
            &mut output,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    assert!(
        receiver.peek().is_none(),
        "expired offset63 head and its later control must reach actual backend in the first 32-frame callback"
    );
    assert_eq!(sender.available_slots(), 16);
    wait_until("resumed child completed", || {
        chain.input_submission_completed_for_test()
    });
    for timeline in (672..=896).step_by(32) {
        assert_eq!(
            audit_render(
                &graph,
                timeline,
                &mut output,
                Some(&mut receiver),
                context(),
                Some(target)
            ),
            None
        );
        if timeline >= 800 {
            for frame in 0..32 {
                let source = (timeline - 128) as usize + frame;
                let expected = (0.1_f32 + (source % 31) as f32 * 0.001_f32) * 0.25;
                for channel in 0..2 {
                    assert_eq!(
                        output[frame * 2 + channel].to_bits(),
                        expected.to_bits(),
                        "FIFO order at {timeline}+{frame} ch{channel}"
                    );
                }
            }
        }
        wait_until("follow-up child completed", || {
            chain.input_submission_completed_for_test()
        });
    }
    graph.stop_processing();
}
#[test]
fn capacity_saturation_and_retry_callbacks_are_allocation_and_free_gated() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let chain = chain(&graph);
    refuse_timeline_interval(&graph, target);
    wait_until("recovery broker did not arm", || chain.recovery_ready());

    let capacity = float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS;
    let (mut sender, mut receiver) = crate::event::event_queue(capacity + 8);
    enqueue_ordered_capacity_gain_events(&mut sender, 96);
    assert_eq!(sender.available_slots(), 6);

    let mut output = vec![0.0; 96 * 2];
    assert_eq!(
        audit_render(
            &graph,
            576,
            &mut output,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    wait_until("first recovered input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    assert!(
        receiver.peek().is_some(),
        "full recovery staging must leave the oldest graph event queued"
    );
    assert_eq!(
        sender.available_slots(),
        capacity + 6,
        "the callback must consume exactly the staging capacity"
    );
    assert_eq!(receiver.peek().unwrap().sample_offset, 0);
    assert_eq!(
        receiver.peek().unwrap().event,
        RtEvent::SetPluginParam {
            instance: instance(HELPER),
            parameter: RtPluginParameter::Vst3ParamId(0),
            value: 0.5,
            write: AutomationWrite::Commit,
        }
    );
    assert_eq!(
        chain.input_submission_sequence_for_test(),
        chain.recovery_watermark_for_test() + 1
    );
    assert_eq!(
        audit_render(
            &graph,
            672,
            &mut output,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    wait_until("second recovered input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    assert!(receiver.peek().is_none());
    assert_eq!(
        chain.input_submission_sequence_for_test(),
        chain.recovery_watermark_for_test() + 2
    );
    assert_eq!(
        sender.available_slots(),
        capacity + 8,
        "the next actual graph callback must retry both retained events"
    );
    render_and_check(
        &graph,
        target,
        768,
        96,
        &mut receiver,
        &[(704, 0.5), (800, 0.25)],
    );
    wait_until("third recovered input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    render_and_check(
        &graph,
        target,
        864,
        96,
        &mut receiver,
        &[(704, 0.5), (800, 0.25)],
    );
    graph.stop_processing();
}

#[test]
fn armed_and_awaiting_actual_capture_remain_incomplete_until_strict_recovery_receipt() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let chain = chain(&graph);
    wait_until("healthy capture exact successful receipt", || {
        chain.editor_capture_token().is_some()
    });
    let initial = graph.sandbox_capture_targets(&project);
    let old = initial
        .iter()
        .find(|t| t.effect.id() == instance(HELPER))
        .unwrap()
        .editor_token
        .unwrap();
    refuse_timeline_interval(&graph, target);
    wait_until("actual broker arm", || chain.recovery_ready());
    assert!(!chain.editor_capture_token_is_current(old));
    let armed = graph.capture_external_plugin_states();
    assert!(armed.states.is_empty());
    assert!(armed.failed_instances.contains(&instance(HELPER)));
    let (mut sender, mut receiver) = crate::event::event_queue(16);
    enqueue_gain_events(&mut sender, 96);
    let mut output = [0.0; 96 * 2];
    assert_eq!(
        audit_render(
            &graph,
            576,
            &mut output,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    wait_until("first resumed actual job complete", || {
        chain.input_submission_completed_for_test()
    });
    assert!(chain.recovery_pending());
    assert!(receiver.peek().is_none());
    let awaiting = graph.capture_external_plugin_states();
    assert!(awaiting.states.is_empty());
    assert!(awaiting.failed_instances.contains(&instance(HELPER)));
    assert_eq!(
        audit_render(
            &graph,
            672,
            &mut output,
            Some(&mut receiver),
            context(),
            Some(target)
        ),
        None
    );
    wait_until("adoption callback child complete", || {
        chain.input_submission_completed_for_test()
    });
    assert!(!chain.recovery_pending());
    let captured = graph.capture_external_plugin_states();
    assert!(captured.failed_instances.is_empty());
    let (_, bytes) = captured
        .states
        .iter()
        .find(|(id, _)| *id == instance(HELPER))
        .unwrap();
    assert_eq!(&bytes[..4], b"FDGS");
    assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 0.25);
    assert!(
        !chain.editor_capture_token_is_current(old),
        "old recovery/control lineage stays stale after healthy capture"
    );
    graph.stop_processing();
}
