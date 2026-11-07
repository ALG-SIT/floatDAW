//! Native acceptance REDs are deliberately opt-in until fixed-quantum ownership is integrated.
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

fn public_loop_red(instrument: bool) {
    let (project, media) = native_project(instrument, 1);
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    // Loading and ordinary playback must succeed before the independent admission RED.
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    assert_eq!(processors.len(), 1);
    assert!(processors[0].1.is_cross_process());
    assert_eq!(processors[0].1.is_instrument(), instrument);
    let result = service.apply_batch(
        Batch::new(
            "supported native cycle",
            vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                enabled: true,
                start_sample: 460,
                end_sample: 537,
            })],
        ),
        service_user_context(1, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8)),
    );
    assert!(
        result.is_ok(),
        "supported native cycle must be implemented, not only admitted: {result:?}"
    );
    service.shutdown().unwrap();
}

#[test]
#[ignore = "acceptance RED: requires native AU and pending fixed-quantum/FIFO integration"]
fn music_foreign_cycle_public_au_audio_fx_acceptance_red() {
    public_loop_red(false);
}

#[test]
#[ignore = "acceptance RED: requires native AU and pending fixed-quantum/FIFO integration"]
fn music_foreign_cycle_public_au_midi_acceptance_red() {
    public_loop_red(true);
}

#[test]
#[cfg(feature = "test-activation-publisher")]
#[ignore = "acceptance RED: requires native AU and pending fixed-quantum/FIFO integration"]
fn music_foreign_cycle_native_fixed_quantum_acceptance_red() {
    let (project, media) = native_project(false, 1);
    let dir = tempfile::tempdir().unwrap();
    // Legacy is an executor prequalification only, never a Music fallback.
    let mut service = EngineService::new_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "legacy fixed-quantum prequalification",
                vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: 460,
                    end_sample: 537,
                })],
            ),
            service_user_context(1, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8)),
        )
        .unwrap();
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    let chain = &processors[0].1;
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0; 256];
    for callback in 0..8 {
        let before = chain.input_submission_sequence_for_test();
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let after = chain.input_submission_sequence_for_test();
        assert_eq!(
            after - before,
            1,
            "callback {callback}: content wraps must not alter the 128-frame host submission quantum"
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
