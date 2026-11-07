//! Native Music cycle acceptance: one packet per host callback across loop wraps.
use super::*;

fn native_project(instrument: bool, effects: usize) -> (Project, PlaybackMedia) {
    let (base, media, _) = m1_self_clap_fixture();
    let audio = &base.tracks()[0];
    let clips = if instrument {
        let extent = float_core::BeatTick::new(float_core::TICKS_PER_QUARTER * 4).unwrap();
        vec![
            Clip::new(
                ClipId::from_uuid(uuid::Uuid::from_u128(0xfc01)),
                ClipPlacement::Musical {
                    start: float_core::BeatTick::ZERO,
                },
                ClipExtent::Musical { len: extent },
                ClipContent::Midi(float_core::MidiClipContent {
                    notes: vec![
                        float_core::Note::new(
                            float_core::BeatTick::new(400 * 40).unwrap(),
                            float_core::BeatTick::new(100 * 40).unwrap(),
                            60,
                            100,
                        ),
                        float_core::Note::new(
                            float_core::BeatTick::new(520 * 40).unwrap(),
                            float_core::BeatTick::new(50 * 40).unwrap(),
                            67,
                            95,
                        ),
                    ],
                    events: vec![],
                    local_start: float_core::BeatTick::ZERO,
                    local_len: extent,
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap(),
        ]
    } else {
        audio.clips().to_vec()
    };
    let chain = (0..effects)
        .map(|n| {
            EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(0xfc10 + n as u128)),
                PluginId {
                    backend: PluginBackendKind::Au,
                    id: if instrument {
                        "aumu:dls :appl"
                    } else {
                        "aufx:lpas:appl"
                    }
                    .into(),
                },
                "owned native cycle probe",
                0,
            )
        })
        .collect();
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                audio.id(),
                if instrument {
                    TrackKind::Midi
                } else {
                    TrackKind::Audio
                },
                "foreign cycle",
                clips,
                chain,
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        if instrument {
            vec![]
        } else {
            base.pool().to_vec()
        },
    )
    .unwrap();
    (
        project,
        if instrument {
            PlaybackMedia::default()
        } else {
            media
        },
    )
}

const LOOP_START: u64 = 460;
const LOOP_END: u64 = 537;
const LOOP_LEN: u64 = LOOP_END - LOOP_START;

fn loop_policy() -> CommandPolicy {
    CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64)
}

fn set_public_loop(service: &mut EngineService, enabled: bool, end: u64, revision: i64) {
    let result = service.apply_batch(
        Batch::new(
            "native cycle",
            vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                enabled,
                start_sample: LOOP_START,
                end_sample: end,
            })],
        ),
        service_user_context(revision, loop_policy()).with_confirmation(true),
    );
    assert!(
        result.is_ok(),
        "supported native cycle must be admitted: {result:?}"
    );
    assert_eq!(service.project().loop_region().enabled(), enabled);
}

/// Loop content heard at physical frame `physical` after a seek to `start`.
fn looped_content(start: u64, physical: i64, end: u64) -> i64 {
    if physical < 0 {
        // Signed preroll before the first rendered frame (6a920f1).
        return start as i64 + physical;
    }
    let len = end - LOOP_START;
    let offset = start - LOOP_START + physical as u64;
    if start + physical as u64 >= end {
        (LOOP_START + offset % len) as i64
    } else {
        (start + physical as u64) as i64
    }
}

/// One native packet per host callback, each from a fully serviced child.
fn assert_one_ready_packet(
    processors: &[(InstanceId, Arc<float_plugin_sandbox::SandboxGainChain>)],
    before: &[(u64, u64)],
    label: &str,
    allow_underrun: bool,
) {
    for ((instance, chain), (submissions, underruns)) in processors.iter().zip(before) {
        assert_eq!(
            chain.input_submission_sequence_for_test() - submissions,
            1,
            "{label} {instance:?}: a content wrap must not become a second packet"
        );
        if !allow_underrun {
            assert_eq!(
                chain.underrun_count() - underruns,
                0,
                "{label} {instance:?}: the child must get a full callback period"
            );
        }
    }
}

fn counters(
    processors: &[(InstanceId, Arc<float_plugin_sandbox::SandboxGainChain>)],
) -> Vec<(u64, u64)> {
    processors
        .iter()
        .map(|(_, chain)| {
            (
                chain.input_submission_sequence_for_test(),
                chain.underrun_count(),
            )
        })
        .collect()
}

struct LoopRun<'a> {
    processors: &'a [(InstanceId, Arc<float_plugin_sandbox::SandboxGainChain>)],
    start: u64,
    end: u64,
    /// Callbacks after a discontinuity that may still miss the reset child.
    transient: usize,
    label: &'a str,
}

/// Renders unaligned, shorter-than-quantum and variable device callbacks from
/// a fresh seek, checking packets and first-sample contexts. Returns the
/// native epoch and whether anything was audible.
fn run_loop(rt: &mut crate::RtProcessor, run: LoopRun<'_>, callbacks: usize) -> (u64, bool) {
    let sizes = [128_usize, 100, 37, 128, 77, 128, 91];
    let mut physical = 0_i64;
    let mut epoch = 0;
    let mut heard = false;
    for callback in 0..callbacks {
        let frames = sizes[callback % sizes.len()];
        let mut output = [0.0_f32; 256];
        let before = counters(run.processors);
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output[..frames * 2]));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let label = format!("{} callback {callback}", run.label);
        assert_one_ready_packet(run.processors, &before, &label, callback < run.transient);
        for (instance, chain) in run.processors {
            let info = chain.last_transport_for_test().unwrap();
            let prefix = if instance.as_uuid().as_u128() == 0xfc11 {
                128
            } else {
                0
            };
            assert_eq!(
                info.project_time_samples,
                looped_content(run.start, physical - prefix, run.end),
                "{label} {instance:?}: packet context is its first input sample"
            );
            assert_ne!(info.flags & float_plugin_sandbox::TRANSPORT_FLAG_CYCLING, 0);
            assert_eq!(info.cycle_start_music, LOOP_START as f64 / 24_000.0);
            assert_eq!(info.cycle_end_music, run.end as f64 / 24_000.0);
            if callback > 0 {
                assert_eq!(
                    info.timeline_epoch, epoch,
                    "{label}: a content wrap must not reset the native DSP epoch"
                );
            }
            epoch = info.timeline_epoch;
        }
        assert!(output.iter().all(|sample| sample.is_finite()));
        heard |= output[..frames * 2]
            .iter()
            .any(|sample| sample.abs() > 1e-6);
        physical += frames as i64;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    (epoch, heard)
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple low-pass AU"]
fn music_foreign_cycle_public_au_audio_fx_loop() {
    let (project, media) = native_project(false, 2);
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    set_public_loop(&mut service, true, LOOP_END, 1);
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    assert_eq!(processors.len(), 2);
    assert!(processors.iter().all(|(_, chain)| chain.is_cross_process()));
    let transport = service.transport();
    assert_eq!(
        (
            transport.loop_enabled(),
            transport.loop_start(),
            transport.loop_end()
        ),
        (true, LOOP_START, LOOP_END)
    );
    transport.seek(LOOP_START);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let run = |start, transient, label| LoopRun {
        processors: &processors,
        start,
        end: LOOP_END,
        transient,
        label,
    };
    let (epoch, heard) = run_loop(&mut rt, run(LOOP_START, 0, "loop"), 28);
    assert!(heard, "native AU output must be audible through the loop");

    // A seek inside the loop is a discontinuity: one new epoch, then steady packets.
    transport.seek(480);
    let (after_seek, _) = run_loop(&mut rt, run(480, 3, "seek"), 14);
    assert_ne!(after_seek, epoch, "seek must start a new native epoch");

    // Stop renders whole idle callbacks; restart resumes from the loop start.
    transport.stop();
    for _ in 0..3 {
        let before = counters(&processors);
        let mut output = [0.0_f32; 256];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_one_ready_packet(&processors, &before, "stopped", true);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    transport.seek(LOOP_START);
    transport.play();
    run_loop(&mut rt, run(LOOP_START, 3, "restart"), 14);
    drop(rt);
    drop(processors);
    drop(graph);

    // Undo/Redo and save/reopen keep the native cycle admitted.
    let policy = loop_policy();
    service.undo(&policy, true).unwrap();
    assert!(!service.project().loop_region().enabled());
    assert!(!service.transport().loop_enabled());
    service.redo(&policy, true).unwrap();
    assert!(service.project().loop_region().enabled());
    assert_eq!(
        (
            service.transport().loop_start(),
            service.transport().loop_end()
        ),
        (LOOP_START, LOOP_END)
    );
    let saved = service.save_project(dir.path(), "native-cycle").unwrap();
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    service.shutdown().unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert!(loaded.project().loop_region().enabled());
    let (_, media) = native_project(false, 2);
    let mut reopened = music(loaded.project().clone(), media, dir.path());
    let graph = reopened.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    let transport = reopened.transport();
    transport.seek(LOOP_START);
    transport.play();
    let mut rt = reopened.take_rt_processor().unwrap();
    for callback in 0..12 {
        let before = counters(&processors);
        let mut output = [0.0_f32; 256];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_one_ready_packet(&processors, &before, &format!("reopened {callback}"), false);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(rt);
    drop(processors);
    drop(graph);
    reopened.shutdown().unwrap();
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple low-pass AU"]
fn music_foreign_cycle_public_loop_edit_while_playing_adopts_retained_stage() {
    let (project, media) = native_project(false, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    set_public_loop(&mut service, true, LOOP_END, 1);
    let transport = service.transport();
    transport.seek(LOOP_START);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0_f32; 256];
    for _ in 0..8 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let old_graph = service.runtime.published_graph_for_test();
    let old_chain = Arc::clone(&old_graph.offline_processors(None)[0].1);
    drop(old_graph);
    // Publish a changed cycle while the callback keeps rendering.
    let handle = std::thread::spawn(move || {
        let mut rendered = 0;
        while rendered < 400 {
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
            rendered += 1;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        rt
    });
    set_public_loop(&mut service, true, 600, 2);
    let mut rt = handle.join().unwrap();
    assert_eq!(service.transport().loop_end(), 600);
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    assert!(
        Arc::ptr_eq(&processors[0].1, &old_chain),
        "a loop edit retains the live native instance"
    );
    transport.seek(LOOP_START);
    let mut physical = 0_i64;
    for callback in 0..16 {
        let before = counters(&processors);
        let mut output = [0.0_f32; 256];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_one_ready_packet(
            &processors,
            &before,
            &format!("edited {callback}"),
            callback < 3,
        );
        let info = processors[0].1.last_transport_for_test().unwrap();
        assert_eq!(
            info.project_time_samples,
            looped_content(LOOP_START, physical, 600)
        );
        physical += 128;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(rt);
    drop(processors);
    drop(graph);
    drop(old_chain);
    service.shutdown().unwrap();
}

/// Expected timeline note events of `native_project(true, _)` in one packet:
/// key 60 400..500 and key 67 520..570 under the 460..537 loop.
fn expected_loop_notes(callback_start: u64, frames: usize) -> Vec<(u32, u8, u8, u8)> {
    let mut expected = Vec::new();
    for offset in 0..frames {
        let physical = callback_start + offset as u64;
        let content = LOOP_START + physical % LOOP_LEN;
        let offset = offset as u32;
        if content == LOOP_START {
            if physical != 0 {
                // A wrap releases the timeline voice held across loop end...
                expected.push((offset, 0x80, 67, 0));
            }
            // ...and chases the note sounding at loop start (mid-note chase).
            expected.push((offset, 0x90, 60, 100));
        } else if content == 500 {
            expected.push((offset, 0x80, 60, 0)); // loop-internal note-off
        } else if content == 520 {
            expected.push((offset, 0x90, 67, 95)); // crosses the wrap
        }
    }
    expected
}

fn packet_notes(chain: &float_plugin_sandbox::SandboxGainChain) -> (usize, Vec<(u32, u8, u8, u8)>) {
    let (frames, events) = chain.published_midi_events_for_test();
    (
        frames,
        events
            .into_iter()
            .filter(|event| matches!(event.data[0] & 0xf0, 0x80 | 0x90))
            .map(|event| {
                (
                    event.sample_offset,
                    event.data[0] & 0xf0,
                    event.data[1],
                    event.data[2],
                )
            })
            .collect(),
    )
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple DLS AU"]
fn music_foreign_cycle_public_au_midi_loop() {
    let (project, media) = native_project(true, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    set_public_loop(&mut service, true, LOOP_END, 1);
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    let (instance, chain) = &processors[0];
    assert!(chain.is_cross_process() && chain.is_instrument());
    let transport = service.transport();
    transport.seek(LOOP_START);
    transport.play();
    // An externally held live note must survive every content wrap.
    assert!(service.trigger_instrument_note(*instance, 72, 90));
    let mut rt = service.take_rt_processor().unwrap();
    let mut peak = 0.0_f32;
    for callback in 0..24_u64 {
        let before = counters(&processors);
        let mut output = [0.0_f32; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_one_ready_packet(
            &processors,
            &before,
            &format!("MIDI callback {callback}"),
            false,
        );
        let (frames, notes) = packet_notes(chain);
        assert_eq!(frames, 128, "one 128-frame packet per callback");
        let mut expected = expected_loop_notes(callback * 128, 128);
        if callback == 0 {
            expected.insert(0, (0, 0x90, 72, 90));
        }
        assert_eq!(
            notes, expected,
            "callback {callback}: packet note coordinates (no duplicate/lost events)"
        );
        peak = output
            .iter()
            .fold(peak, |peak, sample| peak.max(sample.abs()));
        assert!(output.iter().all(|sample| sample.is_finite()));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        peak > 1e-5,
        "Apple DLS must sound through the loop, peak={peak}"
    );
    // Releasing the live note is delivered at the next packet start.
    assert!(service.trigger_instrument_note(*instance, 72, 0));
    let mut output = [0.0_f32; 256];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    let (_, notes) = packet_notes(chain);
    assert_eq!(notes.first(), Some(&(0, 0x80, 72, 0)));
    drop(rt);
    drop(processors);
    drop(graph);
    service.shutdown().unwrap();
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple low-pass AU"]
fn music_foreign_cycle_native_one_packet_per_callback_loop_on_and_off() {
    for looped in [false, true] {
        let (project, media) = native_project(false, 1);
        let dir = tempfile::tempdir().unwrap();
        let mut service = music(project, media, dir.path());
        if looped {
            set_public_loop(&mut service, true, LOOP_END, 1);
        }
        let graph = service.runtime.published_graph_for_test();
        let processors = graph.offline_processors(None);
        let transport = service.transport();
        transport.seek(LOOP_START);
        transport.play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut output = [0.0; 256];
        let mut rows = Vec::new();
        for callback in 0..24 {
            let before = counters(&processors);
            rt.process(&mut output);
            let after = counters(&processors);
            rows.push((after[0].0 - before[0].0, after[0].1 - before[0].1));
            assert_one_ready_packet(
                &processors,
                &before,
                &format!("looped={looped} {callback}"),
                false,
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("looped={looped} (submissions, underruns) per 128-frame callback: {rows:?}");
        drop(rt);
        drop(processors);
        drop(graph);
        service.shutdown().unwrap();
    }
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple low-pass AU"]
fn music_foreign_cycle_native_wrap_keeps_discontinuity_epoch() {
    let (project, media) = native_project(false, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    let chain = &processors[0].1;
    let transport = service.transport();
    // Executor prequalification only: the persisted Music project remains loop OFF.
    // This does not substitute for the public SetLoopRegion acceptance RED.
    assert!(transport.set_loop(true, 460, 640));
    transport.seek(460);
    transport.play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0; 360];
    let mut first_epoch = None;
    for _ in 0..8 {
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let info = chain
            .last_transport_for_test()
            .expect("actual native submission");
        let expected = *first_epoch.get_or_insert(info.timeline_epoch);
        assert_eq!(
            info.timeline_epoch, expected,
            "a content wrap must not ask the native worker to reset its DSP/stream epoch"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(rt);
    drop(processors);
    drop(graph);
    service.shutdown().unwrap();
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "requires owned float-plugin-host and native Apple low-pass AU"]
fn music_foreign_cycle_native_downstream_context_uses_input_content_clock() {
    for music_profile in [true, false] {
        let (project, media) = native_project(false, 2);
        let dir = tempfile::tempdir().unwrap();
        let mut service = if music_profile {
            music(project, media, dir.path())
        } else {
            EngineService::new_with_plugin_exclusions(
                CommandBus::new(project),
                media,
                16,
                dir.path(),
                vec![],
            )
            .unwrap()
        };
        let graph = service.runtime.published_graph_for_test();
        let processors = graph.offline_processors(None);
        assert_eq!(processors.len(), 2);
        assert!(
            processors
                .iter()
                .all(|(_, chain)| chain.raw_latency_samples() == 0)
        );
        let transport = service.transport();
        let mut rt = service.take_rt_processor().unwrap();
        let mut output = [0.0; 256];
        // Every seek starts a new physical-history epoch. Include signed preroll.
        for seek in [500, 0, 1_337] {
            transport.seek(seek);
            transport.play();
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            for (instance, chain) in &processors {
                let info = chain
                    .last_transport_for_test()
                    .expect("actual native packet must be published");
                let prefix = if music_profile && instance.as_uuid().as_u128() == 0xfc11 {
                    128
                } else {
                    0
                };
                let expected = seek as i64 - prefix;
                assert_eq!(
                    info.project_time_samples, expected,
                    "Music uses input-content clock; Legacy keeps its existing callback-head context"
                );
                assert_eq!(info.project_time_music, expected as f64 / 24_000.0);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(rt);
        drop(processors);
        drop(graph);
        service.shutdown().unwrap();
    }
}
