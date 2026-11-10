//! Characterization fingerprints captured on 909d81bb before the host-block rewrite.
//! MIDI fingerprints include every queued byte, its order and exact sample offset.
use super::*;

fn fingerprint(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

fn midi_trace(case: &str) -> u64 {
    let mut graph = super::stop_release_queue_tests::external_midi_graph();
    let track = &mut graph.tracks[0];
    let processor = track.external_midi_processors[0];
    // The local queue is deterministic: this test concerns the host's exact event
    // stream, not child scheduling, DSP, or underrun timing.
    track.processors[processor].processor =
        CompiledProcessorKind::SandboxGain(Arc::new(SandboxGainChain::local_fallback(0)));
    track.midi_notes = [
        (0, 3, 60),
        (3, 7, 62),
        (3, 19, 64),
        (127, 128, 65),
        (128, 257, 67),
        (255, 260, 69),
    ]
    .into_iter()
    .map(|(start_sample, end_sample, key)| CompiledMidiNote {
        clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
        start_sample,
        end_sample,
        key,
        velocity: 100,
        channel: 0,
        frequency_hz: 440.0,
        muted: AtomicBool::new(false),
    })
    .collect();
    track.midi_note_off_indices = (0..track.midi_notes.len()).collect();
    track
        .midi_note_off_indices
        .sort_by_key(|&index| track.midi_notes[index].end_sample);
    track.midi_events = [
        (0, 10),
        (3, 20),
        (3, 30),
        (7, 40),
        (127, 50),
        (128, 60),
        (255, 70),
        (256, 80),
    ]
    .into_iter()
    .map(|(sample, value)| CompiledMidiEvent {
        clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
        sample,
        kind: MidiEventKind::ControlChange {
            controller: 1,
            value,
        },
        channel: 0,
        muted: AtomicBool::new(false),
    })
    .collect();
    let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor else {
        unreachable!()
    };
    let map = crate::transport_map::TransportMap::new();
    let mut bytes = Vec::new();
    for block in 0..4 {
        for frame in 0..256 {
            let sample = match case {
                "blocks" => block * 256 + frame,
                "loop" => (block * 256 + frame) % 83,
                "seek" => [0, 2000, 127, 3][block as usize] + frame,
                "segments" => {
                    if frame < 101 {
                        127 + frame
                    } else {
                        3 + frame - 101
                    }
                }
                _ => unreachable!(),
            };
            let epoch = if case == "seek" { block as u64 + 1 } else { 1 };
            let base = map.record_with_context(sample, 1, epoch, true, case == "loop", |at| {
                crate::transport_map::MusicalSnapshot {
                    tempo: if at < 128 { 83.0 } else { 137.0 },
                    ..Default::default()
                }
            });
            let source = map.lookup(base, 5).unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(sample, 5)
            });
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| {
                track.queue_external_midi_events(source, frame as usize, true)
            });
            assert_eq!(assert_no_alloc::violation_count(), 0);
        }
        let events = chain.queued_midi_events_for_test();
        assert!(!events.is_empty() || block > 0);
        assert!(events.len() < float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS);
        bytes.extend_from_slice(&(block as u32).to_le_bytes());
        for event in events {
            bytes.extend_from_slice(&event.sample_offset.to_le_bytes());
            bytes.extend_from_slice(&event.data);
        }
        let _ = chain.process_block_rt(256);
    }
    fingerprint(bytes)
}

#[test]
fn hostblock_midi_timing_across_block_boundaries() {
    assert_eq!(midi_trace("blocks"), 9628867062626233777);
}

#[test]
fn hostblock_midi_loop_shorter_than_callback() {
    assert_eq!(midi_trace("loop"), 10877898876734500510);
}

#[test]
fn hostblock_midi_seek_rebases_event_and_note_off_cursors() {
    assert_eq!(midi_trace("seek"), 13825541910786029908);
}

#[test]
fn hostblock_midi_tempo_and_transport_map_segments() {
    assert_eq!(midi_trace("segments"), 1117752223295756469);
}

fn hosted_audio(on_master: bool, realtime: bool) -> u64 {
    let (mut graph, instance) = super::hosted_clap_process_failure_tests::hosted_graph(on_master);
    let track = graph
        .tracks
        .iter_mut()
        .find(|track| track.processors.iter().any(|p| p.instance_id == instance))
        .unwrap();
    track.automation.push(CompiledAutomation {
        processor: 0,
        parameter: "low_gain_db".into(),
        values: CompiledAutomationValues::new(vec![
            CompiledAutomationPoint {
                sample: 0,
                value: -6.0,
                curve: CurveShape::Hold,
            },
            CompiledAutomationPoint {
                sample: 63,
                value: 6.0,
                curve: CurveShape::Hold,
            },
            CompiledAutomationPoint {
                sample: 128,
                value: 0.0,
                curve: CurveShape::Hold,
            },
        ]),
        native_event_stride: 1,
    });
    graph.start_processing();
    let mut bytes = Vec::new();
    let mut output = [0.0; 128];
    let (_sender, mut receiver) = crate::event::event_queue(8);
    for start in [0, 64, 128, 0, 63, 127] {
        if realtime {
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| {
                graph.render_block(
                    start,
                    &mut output,
                    &mut receiver,
                    TransportRenderContext {
                        playing: true,
                        recording: false,
                        loop_enabled: false,
                        loop_start: 0,
                        loop_end: 0,
                        timeline_epoch: 0,
                        transport_epoch: 0,
                    },
                )
            });
            assert_eq!(assert_no_alloc::violation_count(), 0);
        } else {
            graph
                .render_offline_block_checked(start, &mut output)
                .unwrap();
        }
        for sample in output {
            bytes.extend_from_slice(&sample.to_bits().to_le_bytes());
        }
    }
    graph.stop_processing();
    fingerprint(bytes)
}

#[test]
#[ignore = "requires same-WT FLOAT_SELF_CLAP_PATH"]
fn hostblock_hosted_source_audio_and_automation_bits() {
    assert_eq!(hosted_audio(false, false), 10860015382658699181);
    assert_eq!(hosted_audio(false, true), 10860015382658699181);
}

#[test]
#[ignore = "requires same-WT FLOAT_SELF_CLAP_PATH"]
fn hostblock_hosted_master_audio_and_automation_bits() {
    assert_eq!(hosted_audio(true, false), 10860015382658699181);
    assert_eq!(hosted_audio(true, true), 10860015382658699181);
}
