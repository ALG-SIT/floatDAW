use super::*;

use crate::event::{AutomationWrite, BlockEvent, RtEvent, RtPluginParameter};

fn chain(graph: &CompiledGraph) -> Arc<SandboxGainChain> {
    graph
        .native_plugin_editor(instance(HELPER))
        .expect("compiled helper editor handle")
        .chain
}

fn wait_until(description: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !ready() {
        assert!(std::time::Instant::now() < deadline, "{description}");
        std::thread::yield_now();
    }
}

fn refuse_timeline_interval(graph: &CompiledGraph, target: usize) {
    let mut output = vec![0.0; 64 * 2];
    let (_, mut events) = crate::event::event_queue(16);
    assert_eq!(
        graph.render_block_impl(512, &mut output, Some(&mut events), context(), Some(target)),
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert!(output.iter().all(|sample| *sample == 0.0));
}

fn enqueue_gain_events(sender: &mut crate::event::RtEventSender, frames: u32) {
    for (sample_offset, value) in [(0, 0.5), (16, 0.25)] {
        sender
            .send(
                frames,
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
            .expect("enqueue context-gain parameter event");
    }
}

fn enqueue_ordered_capacity_gain_events(sender: &mut crate::event::RtEventSender, frames: u32) {
    let capacity = float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS;
    for index in 0..=capacity + 1 {
        let value = if index == capacity {
            0.5
        } else if index == capacity + 1 || index % 2 == 0 {
            0.25
        } else {
            0.5
        };
        sender
            .send(
                frames,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: instance(HELPER),
                        parameter: RtPluginParameter::Vst3ParamId(0),
                        value,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .expect("enqueue ordered graph parameter event");
    }
}

fn render_and_check(
    graph: &CompiledGraph,
    target: usize,
    timeline_start: u64,
    frames: usize,
    events: &mut crate::event::RtEventReceiver,
    gains: &[(u64, f32)],
) {
    let mut output = vec![0.0; frames * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            timeline_start,
            &mut output,
            Some(events),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(result, None);
    for frame in 0..frames {
        let rendered = timeline_start + frame as u64;
        let expected = if rendered < 704 {
            0.0
        } else {
            let source_frame = (rendered - 128) as usize;
            let source = 0.1_f32 + (source_frame % 31) as f32 * 0.001_f32;
            let gain = gains
                .iter()
                .rev()
                .find_map(|(from, gain)| (rendered >= *from).then_some(*gain))
                .unwrap_or(1.0);
            source * gain * (137.0_f64 / 120.0) as f32
        };
        for channel in 0..2 {
            assert_eq!(
                output[frame * 2 + channel].to_bits(),
                expected.to_bits(),
                "timeline {rendered}, channel {channel}"
            );
        }
    }
}

#[test]
fn control_recovery_armed_consumes_parameter_events_in_first_resumed_callback() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let chain = chain(&graph);
    refuse_timeline_interval(&graph, target);

    wait_until("recovery broker did not arm", || chain.recovery_ready());
    assert!(chain.recovery_admits_submission());
    assert!(chain.recovery_pending());

    let (mut sender, mut receiver) = crate::event::event_queue(16);
    enqueue_gain_events(&mut sender, 96);
    render_and_check(
        &graph,
        target,
        576,
        96,
        &mut receiver,
        &[(704, 0.5), (720, 0.25)],
    );
    wait_until("first resumed helper input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    for (timeline_start, gains) in [
        (672, &[(704, 0.5), (720, 0.25)][..]),
        (768, &[(704, 0.5), (720, 0.25)][..]),
        (864, &[(704, 0.5), (720, 0.25)][..]),
    ] {
        render_and_check(&graph, target, timeline_start, 96, &mut receiver, gains);
        if timeline_start < 864 {
            wait_until("resumed helper input did not complete", || {
                chain.input_submission_completed_for_test()
            });
        }
    }
    graph.stop_processing();
}

#[test]
fn control_recovery_awaiting_receipt_consumes_events_before_normal_adoption_callback() {
    let (project, media, selected) = fixture(17, false);
    let graph = compile(&project, &media);
    let target = graph.output_index_for_track(selected).unwrap();
    warm_tap(&graph, target);
    let chain = chain(&graph);
    refuse_timeline_interval(&graph, target);

    wait_until("recovery broker did not arm", || chain.recovery_ready());
    assert!(chain.recovery_admits_submission());

    let (mut sender, mut receiver) = crate::event::event_queue(16);
    render_and_check(&graph, target, 576, 96, &mut receiver, &[]);
    wait_until("child completion did not arrive outside callback", || {
        chain.input_submission_completed_for_test()
    });
    assert!(!chain.recovery_ready());
    assert!(chain.recovery_admits_submission());
    assert!(chain.recovery_pending());

    enqueue_gain_events(&mut sender, 96);
    render_and_check(
        &graph,
        target,
        672,
        96,
        &mut receiver,
        &[(800, 0.5), (816, 0.25)],
    );
    wait_until("awaiting-receipt helper input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    for (timeline_start, gains) in [
        (768, &[(800, 0.5), (816, 0.25)][..]),
        (864, &[(800, 0.5), (816, 0.25)][..]),
    ] {
        render_and_check(&graph, target, timeline_start, 96, &mut receiver, gains);
        if timeline_start == 768 {
            wait_until("resumed helper input did not complete", || {
                chain.input_submission_completed_for_test()
            });
        }
    }
    graph.stop_processing();
}

#[test]
fn control_recovery_capacity_retains_oldest_graph_event_until_next_input_sequence() {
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
        graph.render_block_impl(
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
        graph.render_block_impl(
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
fn control_recovery_closed_retains_parameter_event_until_resumed_callback() {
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
    let mut held_output = vec![0.0; 128 * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            384,
            &mut held_output,
            Some(&mut receiver),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(result, None);
    assert!(held_output.iter().all(|sample| *sample == 0.0));
    wait_until("real helper child did not enter the closed gate", || {
        gate.entered()
    });
    assert!(!chain.input_submission_completed_for_test());

    let mut refused_output = vec![0.0; 64 * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            512,
            &mut refused_output,
            Some(&mut receiver),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        result,
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert!(refused_output.iter().all(|sample| *sample == 0.0));

    sender
        .send(
            32,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance: instance(HELPER),
                    parameter: RtPluginParameter::Vst3ParamId(0),
                    value: 0.5,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .expect("enqueue parameter event while recovery gate is closed");
    let mut pending_output = vec![0.0; 32 * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            576,
            &mut pending_output,
            Some(&mut receiver),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(
        result,
        Some(GraphRenderFailure::Processor(instance(HELPER)))
    );
    assert!(pending_output.iter().all(|sample| *sample == 0.0));
    assert_eq!(
        receiver.peek().map(|event| event.event),
        Some(RtEvent::SetPluginParam {
            instance: instance(HELPER),
            parameter: RtPluginParameter::Vst3ParamId(0),
            value: 0.5,
            write: AutomationWrite::Commit,
        }),
        "the actual event consumer must leave the control queued during closed recovery"
    );

    gate.release();
    wait_until("held real helper input did not complete", || {
        chain.input_submission_completed_for_test()
    });
    wait_until("autonomous recovery broker did not become ready", || {
        chain.recovery_ready()
    });

    let mut resumed_output = vec![0.0; 96 * 2];
    assert_no_alloc::reset_violation_count();
    let result = assert_no_alloc::assert_no_alloc(|| {
        graph.render_block_impl(
            608,
            &mut resumed_output,
            Some(&mut receiver),
            context(),
            Some(target),
        )
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
    assert_eq!(result, None);
    assert!(
        receiver.peek().is_none(),
        "resumed callback must consume control"
    );
    for frame in 0..96 {
        let rendered = 608 + frame as u64;
        let expected = if rendered < 736 {
            0.0
        } else {
            let source_index = (rendered - 128) as usize;
            (0.1_f32 + (source_index % 31) as f32 * 0.001_f32) * 0.5
        };
        for channel in 0..2 {
            assert_eq!(
                resumed_output[frame * 2 + channel].to_bits(),
                expected.to_bits(),
                "timeline {rendered}, channel {channel}"
            );
        }
    }
    wait_until("resumed helper input did not complete", || {
        chain.input_submission_completed_for_test()
    });

    for timeline_start in [704_u64, 800, 896] {
        let mut output = vec![0.0; 96 * 2];
        assert_no_alloc::reset_violation_count();
        let result = assert_no_alloc::assert_no_alloc(|| {
            graph.render_block_impl(
                timeline_start,
                &mut output,
                Some(&mut receiver),
                context(),
                Some(target),
            )
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(result, None);
        for frame in 0..96 {
            let rendered = timeline_start + frame as u64;
            let expected = if rendered < 736 {
                0.0
            } else {
                let source_index = (rendered - 128) as usize;
                (0.1_f32 + (source_index % 31) as f32 * 0.001_f32) * 0.5
            };
            for channel in 0..2 {
                assert_eq!(
                    output[frame * 2 + channel].to_bits(),
                    expected.to_bits(),
                    "timeline {rendered}, channel {channel}"
                );
            }
        }
        if timeline_start < 896 {
            wait_until("resumed helper input did not complete", || {
                chain.input_submission_completed_for_test()
            });
        }
    }
    graph.stop_processing();
}

#[path = "stage_context_refusal_acceptance_tests.rs"]
mod acceptance_tests;
