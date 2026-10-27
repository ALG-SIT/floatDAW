//! G4 public-callback allocation/free qualification at actual control saturation.
//! The allocator observes the host Rust boundary, not arbitrary foreign allocators.
use float_core::{
    Actor, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, Db, EffectInstance, InstanceId, MediaAsset,
    MediaId, MediaStorageMode, MixerState, PermissionLevel, PluginBackendKind, PluginId, Project,
    ProjectId, ProjectMeta, SampleTime, SetEffectParam, StretchMode, TempoMap, TimeSignature,
    Timestamp, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{
    AutomationWrite, BlockEvent, EngineService, EngineServiceThread, GraphCompiler, PlaybackMedia,
    PlaybackRuntime, RtEvent, RtPluginParameter, RtProcessor, RtTrackParameter,
};
use float_media::MediaBuffer;
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn source(frame: usize) -> [f32; 2] {
    [
        0.125 + (frame % 128) as f32 / 1024.0,
        -0.25 + (frame % 128) as f32 / 2048.0,
    ]
}

fn fixture(clap: bool) -> (Project, PlaybackMedia, InstanceId, TrackId) {
    let track = TrackId::from_uuid(Uuid::from_u128(0xa404));
    let instance = InstanceId::from_uuid(Uuid::from_u128(0xa405));
    let media_id = MediaId::from_uuid(Uuid::from_u128(0xa406));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "G4 audit",
        0,
    );
    for (name, value) in G4_AUDIT_EQ_SEED {
        effect.set_param(name.into(), value);
    }
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xa407)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(4096).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 4096, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(Uuid::from_u128(0xa408)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![Track::from_parts(
            track,
            TrackKind::Audio,
            "source",
            vec![clip],
            if clap { vec![effect] } else { vec![] },
            vec![],
            TrackMixState::default(),
        )],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/g4-source.wav",
            "g4-source",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(
            (0..4096)
                .flat_map(|frame| {
                    if clap {
                        g4_audit_eq_source(frame)
                    } else {
                        source(frame)
                    }
                })
                .collect::<Vec<_>>(),
            2,
            48_000,
        )
        .unwrap(),
    )]);
    (project, media, instance, track)
}

const G4_AUDIT_EQ_SEED: [(&str, f64); 4] = [
    ("low_gain_db", -3.0),
    ("mid_gain_db", 4.0),
    ("mid_frequency_hz", 730.0),
    ("high_gain_db", -2.0),
];

fn g4_audit_eq_source(n: usize) -> [f32; 2] {
    [
        0.125_f32 + (n % 257) as f32 / 2048.0_f32,
        -0.25_f32 + ((3 * n + 7) % 251) as f32 / 4096.0_f32,
    ]
}

fn g4_audit_eq_seed() -> float_dsp::ThreeBandEq {
    use float_dsp::StereoProcessor;
    let mut eq = float_dsp::ThreeBandEq::new(48_000);
    for (name, value) in G4_AUDIT_EQ_SEED {
        assert!(eq.set_parameter(name, value), "legal seed {name}={value}");
    }
    eq
}

// Caller supplies absolute source coordinates and ordered local setter points;
// neither runtime output nor a compiled plan supplies reference inputs/history.
fn g4_audit_eq_direct(
    eq: &mut float_dsp::ThreeBandEq,
    source_start: usize,
    points: &[(usize, &str, f64)],
    output: &mut [f32],
) {
    use float_dsp::StereoProcessor;
    assert_eq!(output.len() % 2, 0);
    assert!(points.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let mut point = 0;
    for (frame, stereo) in output.chunks_exact_mut(2).enumerate() {
        while point < points.len() && points[point].0 <= frame {
            let (_, name, value) = points[point];
            assert!(eq.set_parameter(name, value), "legal point {name}={value}");
            point += 1;
        }
        let mut source = g4_audit_eq_source(source_start + frame);
        eq.process_stereo(&mut source);
        stereo.copy_from_slice(&source);
    }
    assert_eq!(point, points.len(), "all setter points must fit this block");
}

// Independent presentation contract, audited against graph.rs
// EFFECT_RAMP_MILLISECONDS/effect_declick_ramp_samples and runtime.rs's revision
// detection + final stereo loop. Service queued_edit calls update_mix_parameters,
// whose revision increment starts this ramp even for a queued foreign parameter.
// At 48 kHz the 30 ms effect transition is exactly 1440 frames. Keep raw DSP
// separate; from is the independent preceding presented sample, never RT output.
fn g5_audit_eq_present(raw: &[f32], from: [f32; 2], elapsed: usize, output: &mut [f32]) {
    const RAMP_FRAMES: usize = 1440;
    assert_eq!(48_000_usize * 30 / 1_000, RAMP_FRAMES);
    assert_eq!(raw.len(), output.len());
    assert_eq!(raw.len() % 2, 0);
    assert!(elapsed + raw.len() / 2 <= RAMP_FRAMES);
    for (j, (raw, presented)) in raw
        .chunks_exact(2)
        .zip(output.chunks_exact_mut(2))
        .enumerate()
    {
        let mix = (elapsed + j) as f32 / RAMP_FRAMES as f32;
        for channel in 0..2 {
            presented[channel] = from[channel] + (raw[channel] - from[channel]) * mix;
        }
    }
}

fn g4_audit_eq_assert_bits(actual: &[f32], expected: &[f32], phase: &str) {
    assert_eq!(actual.len(), expected.len());
    for (sample, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{phase}: frame={} channel={} actual={actual:?} expected={expected:?}; diagnose DSP family/source/presentation before proceeding",
            sample / 2,
            sample % 2,
        );
    }
}

fn g4_audit_eq_assert_negative(expected: &[f32], negative: &[f32], label: &str) {
    assert_eq!(expected.len(), negative.len());
    assert_eq!(expected.len() % 2, 0);
    for channel in 0..2 {
        assert!(
            expected
                .iter()
                .skip(channel)
                .step_by(2)
                .zip(negative.iter().skip(channel).step_by(2))
                .any(|(expected, negative)| expected.to_bits() != negative.to_bits()),
            "{label}: channel={channel} must differ from the intended continuation"
        );
    }
}

fn audit(rt: &mut RtProcessor, output: &mut [f32]) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(output));
    assert_eq!(
        assert_no_alloc::violation_count(),
        0,
        "actual callback allocated or freed host memory"
    );
}

fn calibrate() {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        let allocation = Box::new(0x5a_u64);
        std::hint::black_box(&allocation);
        drop(allocation);
    });
    assert!(
        assert_no_alloc::violation_count() >= 2,
        "positive control must observe allocation and free"
    );
    assert_no_alloc::reset_violation_count();
}

#[test]
#[ignore = "requires same-WT rebuilt selfCLAP; audits saturated callback and shorter retry"]
fn saturated_native_capacity_and_short_retry_have_no_host_allocations_or_frees() {
    calibrate();
    // All expected/negative state and buffers are independent of the real service.
    let zero_points = vec![(0, "low_gain_db", 0.0); 4096];
    let retry_points = [(0, "low_gain_db", 6.0), (0, "low_gain_db", 6.0)];
    let mut reference = g4_audit_eq_seed();
    let mut expected_warm = [0.0; 2048];
    let mut raw_saturated = [0.0; 128];
    let mut raw_retry = [0.0; 64];
    let mut expected_saturated = [0.0; 128];
    let mut expected_retry = [0.0; 64];
    g4_audit_eq_direct(&mut reference, 0, &[], &mut expected_warm);
    let from = [expected_warm[2046], expected_warm[2047]];
    // Full rejects the next parameter, but processes this audio block normally.
    g4_audit_eq_direct(&mut reference, 1024, &zero_points, &mut raw_saturated);
    g4_audit_eq_direct(&mut reference, 1088, &retry_points, &mut raw_retry);
    g5_audit_eq_present(&raw_saturated, from, 0, &mut expected_saturated);
    // stop/save/play has no intervening callback or generation change. The raw
    // native retry points do not change revision, so the same ramp continues.
    g5_audit_eq_present(&raw_retry, from, 64, &mut expected_retry);
    let mut fresh = g4_audit_eq_seed();
    let mut raw_negative = [0.0; 64];
    let mut negative = [0.0; 64];
    g4_audit_eq_direct(&mut fresh, 1088, &retry_points, &mut raw_negative);
    g5_audit_eq_present(&raw_negative, from, 64, &mut negative);
    g4_audit_eq_assert_negative(&expected_retry, &negative, "Full fresh state");
    let mut wrong_source = g4_audit_eq_seed();
    let mut scratch_warm = [0.0; 2048];
    let mut scratch_saturated = [0.0; 128];
    g4_audit_eq_direct(&mut wrong_source, 0, &[], &mut scratch_warm);
    g4_audit_eq_direct(
        &mut wrong_source,
        1024,
        &zero_points,
        &mut scratch_saturated,
    );
    g4_audit_eq_direct(&mut wrong_source, 1024, &retry_points, &mut raw_negative);
    g5_audit_eq_present(&raw_negative, from, 64, &mut negative);
    g4_audit_eq_assert_negative(&expected_retry, &negative, "Full wrong source");
    g4_audit_eq_assert_negative(
        &expected_retry,
        &expected_saturated[64..],
        "Full repeated old successful presented block tail",
    );
    g4_audit_eq_assert_negative(
        &expected_saturated,
        &raw_saturated,
        "Full missing presentation transition",
    );
    g4_audit_eq_assert_negative(&expected_retry, &raw_retry, "Full retry missing transition");
    let restart_from = [expected_saturated[126], expected_saturated[127]];
    g5_audit_eq_present(&raw_retry, restart_from, 0, &mut negative);
    g4_audit_eq_assert_negative(&expected_retry, &negative, "Full retry ramp restart");
    let path = std::path::PathBuf::from(
        std::env::var_os("FLOAT_SELF_CLAP_PATH").expect("explicit rebuilt selfCLAP path"),
    );
    let profile = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    assert_eq!(
        path.canonicalize().unwrap().parent(),
        Some(profile.as_path()),
        "same target profile only"
    );
    let (project, media, instance, _) = fixture(true);
    let dir = tempfile::tempdir().unwrap();
    let engine =
        EngineService::new_with_project_dir(CommandBus::new(project), media, 8192, dir.path())
            .unwrap();
    let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
    // Admit a real control so targeted seed Save captures a vendor blob.
    service
        .send_event(
            64,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance,
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: -3.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    service.transport().play();
    let mut output = [0.0; 128];
    assert!(!service.transport().loop_enabled());
    assert!(!service.transport().is_metronome_enabled());
    let generation = service.snapshot().unwrap().graph_generation();
    for callback in 0..16 {
        rt.process(&mut output);
        g4_audit_eq_assert_bits(
            &output,
            &expected_warm[callback * 128..(callback + 1) * 128],
            "Full warm each callback source[0,1024)",
        );
        assert_eq!(rt.active_generation_for_test(), Some(generation));
    }
    service.transport().stop();
    let seed = service.save_project(dir.path(), "g4-audit-seed").unwrap();
    assert!(
        !seed.plugin_state_capture_incomplete,
        "no degraded plugin pass"
    );
    assert!(!seed.plugin_state_capture_deferred);
    let snapshot = service.snapshot().unwrap();
    let old_ref = snapshot.project().tracks()[0].chain()[0]
        .state_ref()
        .unwrap();
    let old = float_persist::load_plugin_state(dir.path(), old_ref).unwrap();
    let vendor: serde_json::Value = serde_json::from_slice(&old).unwrap();
    for (name, value) in G4_AUDIT_EQ_SEED {
        assert_eq!(vendor[name], value, "seed Save {name}");
    }
    for _ in 0..4096 {
        service
            .send_event(
                64,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::ClapParamId(0),
                        value: 0.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }
    // Native capacity is 4096. This raw event remains receiver-owned on Full;
    // HOL refusal also retains the following committed CommandBus event.
    service
        .send_event(
            64,
            BlockEvent {
                sample_offset: 63,
                event: RtEvent::SetPluginParam {
                    instance,
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: 6.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    service
        .apply_batch(
            Batch::new(
                "G4 final committed control",
                vec![Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "low_gain_db".into(),
                    value: 6.0,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
    service.transport().play();
    audit(&mut rt, &mut output); // actually full4096: final committed event remains host-owned
    g4_audit_eq_assert_bits(
        &output,
        &expected_saturated,
        "Full saturated source[1024,1088)",
    );
    assert_eq!(rt.active_generation_for_test(), Some(generation));
    assert_eq!(service.snapshot().unwrap().graph_generation(), generation);
    service.transport().stop();
    let pending = service
        .save_project(dir.path(), "g4-audit-pending")
        .unwrap();
    assert!(pending.plugin_state_capture_incomplete);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let effect = &loaded.project().tracks()[0].chain()[0];
    assert_eq!(effect.params().get("low_gain_db"), Some(&6.0));
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), effect.state_ref().unwrap()).unwrap(),
        old
    );
    service.transport().play();
    audit(&mut rt, &mut output[..64]); // next physical callback is only32 frames
    g4_audit_eq_assert_bits(
        &output[..64],
        &expected_retry,
        "Full retry source[1088,1120)",
    );
    assert_eq!(rt.active_generation_for_test(), Some(generation));
    assert_eq!(service.snapshot().unwrap().graph_generation(), generation);
    service.transport().stop();
    let settled = service
        .save_project(dir.path(), "g4-audit-settled")
        .unwrap();
    assert!(!settled.plugin_state_capture_incomplete);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let effect = &loaded.project().tracks()[0].chain()[0];
    assert!(effect.params().is_empty());
    let vendor: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(dir.path(), effect.state_ref().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(vendor["low_gain_db"], 6.0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires same-WT rebuilt selfCLAP; calibrates queued-batch presentation without Full"]
fn g5_healthy_queued_batch_matches_independent_eq_and_presentation() {
    calibrate();
    let mut reference = g4_audit_eq_seed();
    let mut expected_warm = [0.0; 2048];
    let mut raw = [0.0; 128];
    let mut expected = [0.0; 128];
    g4_audit_eq_direct(&mut reference, 0, &[], &mut expected_warm);
    g4_audit_eq_direct(&mut reference, 1024, &[(0, "low_gain_db", 6.0)], &mut raw);
    let from = [expected_warm[2046], expected_warm[2047]];
    g5_audit_eq_present(&raw, from, 0, &mut expected);
    g4_audit_eq_assert_negative(&expected, &raw, "healthy missing presentation transition");
    let path = std::path::PathBuf::from(
        std::env::var_os("FLOAT_SELF_CLAP_PATH").expect("explicit rebuilt selfCLAP path"),
    );
    let profile = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    assert_eq!(
        path.canonicalize().unwrap().parent(),
        Some(profile.as_path()),
        "same target profile only"
    );
    let (project, media, instance, _) = fixture(true);
    let dir = tempfile::tempdir().unwrap();
    let engine =
        EngineService::new_with_project_dir(CommandBus::new(project), media, 8192, dir.path())
            .unwrap();
    let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
    assert!(!service.transport().loop_enabled());
    assert!(!service.transport().is_metronome_enabled());
    let generation = service.snapshot().unwrap().graph_generation();
    service.transport().play();
    let mut output = [0.0; 128];
    for callback in 0..16 {
        audit(&mut rt, &mut output);
        g4_audit_eq_assert_bits(
            &output,
            &expected_warm[callback * 128..(callback + 1) * 128],
            "healthy warm source[0,1024)",
        );
        assert_eq!(rt.active_generation_for_test(), Some(generation));
    }
    service
        .apply_batch(
            Batch::new(
                "G5 healthy queued presentation calibration",
                vec![Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: "low_gain_db".into(),
                    value: 6.0,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4),
            ),
        )
        .unwrap();
    audit(&mut rt, &mut output);
    g4_audit_eq_assert_bits(&output, &expected, "healthy queued batch source[1024,1088)");
    assert_eq!(rt.active_generation_for_test(), Some(generation));
    assert_eq!(service.snapshot().unwrap().graph_generation(), generation);
    service.transport().stop();
    let saved = service
        .save_project(dir.path(), "g5-healthy-presentation")
        .unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(!saved.plugin_state_capture_deferred);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let effect = &loaded.project().tracks()[0].chain()[0];
    assert!(effect.params().is_empty());
    let vendor: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(dir.path(), effect.state_ref().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(vendor["low_gain_db"], 6.0);
    for (name, value) in G4_AUDIT_EQ_SEED.into_iter().skip(1) {
        assert_eq!(vendor[name], value, "healthy retained seed {name}");
    }
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn physical_loop_split_fifo_and_overflow_are_alloc_free_and_sample_exact() {
    calibrate();
    for overflow in [false, true] {
        let (project, media, _, track) = fixture(false);
        let graph = GraphCompiler::new().compile(&project, &media, 1).unwrap();
        let mut runtime = PlaybackRuntime::new(graph, 1);
        let transport = runtime.transport();
        assert!(transport.set_loop(true, 0, 32));
        let mut rt = runtime.take_rt_processor().unwrap();
        if overflow {
            runtime
                .event_sender()
                .send(
                    64,
                    BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::SetParam {
                            track,
                            parameter: RtTrackParameter::Pan,
                            value: 0.0,
                            write: None,
                        },
                    },
                )
                .unwrap();
        }
        runtime
            .event_sender()
            .send(
                64,
                BlockEvent {
                    sample_offset: 63,
                    event: RtEvent::SetParam {
                        track,
                        parameter: RtTrackParameter::GainDb,
                        value: 6.0,
                        write: None,
                    },
                },
            )
            .unwrap();
        transport.play();
        let mut output = [0.0; 128];
        audit(&mut rt, &mut output);
        for physical in 0..64 {
            let local = physical % 32;
            let fade_out = (32 - local) as f32 / 720.0;
            let fade = if physical < 32 {
                fade_out
            } else {
                fade_out.min(local as f32 / 720.0)
            };
            let gain = if physical == 63 {
                10.0_f32.powf(6.0 / 20.0)
            } else {
                1.0
            };
            for (channel, sample) in source(local).into_iter().enumerate() {
                let expected = sample * gain * fade;
                assert!(
                    (output[physical * 2 + channel] - expected).abs() < 1e-7,
                    "overflow={overflow} physical={physical} channel={channel}"
                );
            }
        }
        drop(rt);
        runtime.shutdown().unwrap();
    }
}
