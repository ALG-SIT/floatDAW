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

#[test]
#[ignore = "requires the macOS AULowpass and FLOAT_PLUGIN_HOST"]
fn music_au_missing_override_survives_but_new_write_is_atomic() {
    let (project, media) = native_project(false, 1);
    let instance = project.tracks()[0].chain()[0].id();
    let set = |key: &str, value| {
        Command::SetEffectParam(float_core::SetEffectParam {
            instance,
            param_id: key.into(),
            value,
        })
    };
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new("saved", vec![set("4294967294", 0.4), set("au:0", 400.)]),
        service_user_context(0, loop_policy()),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(bus.project().clone(), media, dir.path());
    let editor = service.runtime.native_plugin_editor(instance).unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    for _ in 0..12 {
        rt.process(&mut [0.; 256]);
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    assert_eq!(editor.chain.read_parameter(0).unwrap(), 400.);
    let old = service.project().clone();
    let revision = service.revision();
    assert!(
        service
            .apply_batch(
                Batch::new("edit", vec![set("au:0", 1200.), set("4294967294", 0.7)]),
                service_user_context(1, loop_policy()),
            )
            .is_err()
    );
    assert_eq!(service.project(), &old);
    assert_eq!(service.revision(), revision);
    assert!(editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
    assert_eq!(editor.chain.read_parameter(0).unwrap(), 400.);
}

#[test]
#[ignore = "requires owned native AU host"]
fn music_joint_native_au_lane_short_loop_pcm() {
    joint_native_loop_pcm(
        PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:lpas:appl".into(),
        },
        [16000.0, 100.0, 5000.0],
    );
}

fn joint_sdk_cache() -> &'static std::path::Path {
    static CACHE: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let cache = tempfile::tempdir().unwrap();
            assert!(float_plugin::use_vst3_cache_dir(cache.path().to_path_buf()));
            cache
        })
        .path()
}

#[test]
#[ignore = "requires actual SDK AGain bundle and host"]
fn music_joint_native_sdk_lane_short_loop_pcm() {
    let cache = joint_sdk_cache();
    let bundle = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").expect("real SDK bundle required"),
    );
    assert!(bundle.join("Contents/MacOS/again").is_file());
    let descriptors = float_plugin::Vst3Backend.scan_in(&[bundle], cache);
    let effect = descriptors
        .iter()
        .find(|d| d.name == "AGain VST3" && d.capability == float_plugin::PluginCapability::Effect)
        .unwrap();
    joint_native_loop_pcm(
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: effect.plugin_id.id.clone(),
        },
        [0.25, 0.75, 0.5],
    );
}

fn joint_native_loop_pcm(plugin: PluginId, values: [f64; 3]) {
    let au = plugin.backend == PluginBackendKind::Au;
    let (base, media) = native_project(false, 1);
    let instance = base.tracks()[0].chain()[0].id();
    let source = &base.tracks()[0];
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                source.id(),
                source.kind(),
                source.name(),
                source.clips().to_vec(),
                vec![EffectInstance::new(instance, plugin, "joint native", 0)],
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let prefix = if au { "au" } else { "vst3" };
    service
        .apply_batch(
            Batch::new(
                "native loop lane",
                [(0, values[0]), (479, values[1]), (511, values[2])]
                    .into_iter()
                    .map(|(at, value)| {
                        Command::AddAutomationPoint(float_core::AddAutomationPoint {
                            target: format!("{}:{prefix}:0", instance.as_uuid()),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::new(at).unwrap(),
                            },
                            value,
                            curve: Some(float_core::CurveShape::Hold),
                        })
                    })
                    .collect(),
            ),
            service_user_context(1, loop_policy()).with_confirmation(true),
        )
        .unwrap();
    set_public_loop(&mut service, true, LOOP_END, 2);
    for (id, value) in [(u32::MAX, values[0]), (0, if au { 24000.0 } else { 1.1 })]
        .into_iter()
        .chain((!au).then_some((1, 0.5)))
    {
        let before = service.project().clone();
        let revision = service.bus.revision();
        assert!(
            service
                .apply_batch(
                    Batch::new(
                        "atomic invalid native lane in loop",
                        vec![
                            Command::RenameTrack(float_core::RenameTrack {
                                track: source.id(),
                                name: "must not commit".into()
                            }),
                            Command::AddAutomationPoint(float_core::AddAutomationPoint {
                                target: format!("{}:{prefix}:{id}", instance.as_uuid()),
                                at: ClipPlacement::Absolute {
                                    start: SampleTime::new(500).unwrap()
                                },
                                value,
                                curve: Some(float_core::CurveShape::Hold)
                            })
                        ]
                    ),
                    service_user_context(3, loop_policy()).with_confirmation(true)
                )
                .is_err()
        );
        assert_eq!(service.project(), &before);
        assert_eq!(service.bus.revision(), revision);
    }
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    assert_eq!(processors.len(), 1);
    let mut reference = float_au::AuProcessor::instantiate(
        &float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap(),
        48000.0,
        128,
    )
    .unwrap();
    // Render from zero: no seek/reset transient can mask the first PCM oracle.
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut expected = Vec::new();
    let mut wet_dry = 0.0_f64;
    let declick = graph.declick_ramp_samples() as usize;
    for callback in 0..24 {
        let before = counters(&processors);
        let mut output = [0.0_f32; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_one_ready_packet(&processors, &before, "joint AU", false);
        let events = processors[0].1.published_parameter_events_for_test();
        assert_eq!(
            events.len(),
            128,
            "one generated native point per physical input frame"
        );
        for (offset, event) in events.iter().enumerate() {
            let physical = callback * 128 + offset;
            let content = if physical < LOOP_END as usize {
                physical
            } else {
                LOOP_START as usize + (physical - LOOP_START as usize) % LOOP_LEN as usize
            };
            assert_eq!(event.sample_offset, offset as u32, "no double rebase");
            assert_eq!(
                event.value,
                if content < 479 {
                    values[0]
                } else if content < 511 {
                    values[1]
                } else {
                    values[2]
                }
            );
        }
        for offset in 0..128 {
            let physical = callback * 128 + offset;
            let content = if physical < LOOP_END as usize {
                physical
            } else {
                LOOP_START as usize + (physical - LOOP_START as usize) % LOOP_LEN as usize
            };
            let value = if content < 479 {
                values[0]
            } else if content < 511 {
                values[1]
            } else {
                values[2]
            };
            let stereo = m1_self_clap_source(content);
            let mut l = [stereo[0] * value as f32];
            let mut r = [stereo[1] * value as f32];
            if au {
                reference.set_parameter(0, value, 0).unwrap();
                reference
                    .process_buses(
                        &[float_au::AuInputBus {
                            channels: 2,
                            left: Some(&stereo[..1]),
                            right: Some(&stereo[1..]),
                        }],
                        &mut [float_au::AuOutputBus {
                            channels: 2,
                            left: &mut l,
                            right: &mut r,
                        }],
                    )
                    .unwrap();
            }
            expected.extend([l[0], r[0]]);
            for ch in 0..2 {
                let oracle = if physical < 128 {
                    0.0
                } else {
                    expected[(physical - 128) * 2 + ch]
                };
                // Music's existing output de-click is applied at physical output
                // time, independently of the retained native input content.
                let out_gain = (LOOP_END as usize - content).min(declick) as f32 / declick as f32;
                let in_gain = if physical < LOOP_END as usize {
                    1.0
                } else {
                    ((physical - LOOP_END as usize) % LOOP_LEN as usize) as f32 / declick as f32
                };
                let oracle = oracle * out_gain.min(in_gain);
                assert!(
                    (output[offset * 2 + ch] - oracle).abs() < 1e-5,
                    "joint AU physical {physical} ch{ch}: {} != {oracle}",
                    output[offset * 2 + ch]
                );
                if physical >= 128 {
                    let dry_content = physical - 128;
                    let dry_content = if dry_content < LOOP_END as usize {
                        dry_content
                    } else {
                        LOOP_START as usize
                            + (dry_content - LOOP_START as usize) % LOOP_LEN as usize
                    };
                    wet_dry += (oracle
                        - m1_self_clap_source(dry_content)[ch] * out_gain.min(in_gain))
                    .powi(2) as f64;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(wet_dry > 0.001, "oracle must reject dry fallback");
    drop(rt);
    drop(processors);
    drop(graph);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires owned native AU host"]
fn music_joint_native_builtin_midi_lowpass_lane_pdc() {
    joint_native_midi_lowpass_lane_pdc(
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.synth".into(),
        },
        0,
    );
}

#[test]
#[ignore = "requires actual SDK note-expression synth bundle and native host"]
fn music_joint_native_vst3_instrument_lowpass_lane_pdc() {
    let again = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").expect("SDK bundle required"),
    );
    let bundle = again.parent().unwrap().join("note-expression-synth.vst3");
    assert!(
        bundle.is_dir(),
        "only qualify the existing real SDK instrument"
    );
    let descriptors = float_plugin::Vst3Backend.scan_in(&[bundle], joint_sdk_cache());
    let instrument = descriptors
        .iter()
        .find(|d| d.capability == float_plugin::PluginCapability::Instrument)
        .expect("real SDK instrument class");
    eprintln!("joint actual SDK instrument {}", instrument.name);
    joint_native_midi_lowpass_lane_pdc(
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: instrument.plugin_id.id.clone(),
        },
        128,
    );
}

fn joint_native_midi_lowpass_lane_pdc(plugin: PluginId, prefix_lag: usize) {
    let (base, _) = native_project(true, 1);
    let track = &base.tracks()[0];
    let instance = track.chain()[0].id();
    let mut synth = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xfc98)),
        plugin,
        "synth",
        0,
    );
    if prefix_lag != 0 {
        // SDK Note Expression Synth defaults Noise Volume to 0.1 and uses
        // rand() for brown noise. Disable only that catalog parameter so a
        // separate native instance is a deterministic complete PCM oracle.
        synth.set_param("vst3:1".into(), 0.0);
    }
    let lowpass = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:lpas:appl".into(),
        },
        "lowpass",
        0,
    );
    let project = |wet| {
        Project::new(
            base.meta().clone(),
            vec![
                Track::from_parts(
                    track.id(),
                    TrackKind::Midi,
                    track.name(),
                    track.clips().to_vec(),
                    if wet {
                        vec![synth.clone(), lowpass.clone()]
                    } else {
                        vec![synth.clone()]
                    },
                    vec![],
                    TrackMixState::default(),
                ),
                base.tracks()[1].clone(),
            ],
            base.mixer().clone(),
            vec![],
        )
        .unwrap()
    };
    let dry_dir = tempfile::tempdir().unwrap();
    let dry = music(project(false), PlaybackMedia::default(), dry_dir.path());
    let source = dry.render_current(0, 2048).unwrap();
    assert!(source.samples.iter().any(|s| s.abs() > 1e-4));
    dry.shutdown().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project(true), PlaybackMedia::default(), dir.path());
    service
        .apply_batch(
            Batch::new(
                "MIDI native FX lane",
                [(0, 16000.0), (479, 100.0), (511, 5000.0)]
                    .into_iter()
                    .map(|(at, value)| {
                        Command::AddAutomationPoint(float_core::AddAutomationPoint {
                            target: format!("{}:au:0", instance.as_uuid()),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::new(at).unwrap(),
                            },
                            value,
                            curve: Some(float_core::CurveShape::Hold),
                        })
                    })
                    .collect(),
            ),
            service_user_context(1, loop_policy()).with_confirmation(true),
        )
        .unwrap();
    let actual = service.render_current(0, 2048).unwrap();
    let mut reference = float_au::AuProcessor::instantiate(
        &float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap(),
        48000.0,
        128,
    )
    .unwrap();
    let mut expected = vec![0.0; 256];
    for frame in 0_usize..1920 {
        reference
            .set_parameter(
                0,
                if frame.saturating_sub(prefix_lag) < 479 {
                    16000.0
                } else if frame.saturating_sub(prefix_lag) < 511 {
                    100.0
                } else {
                    5000.0
                },
                0,
            )
            .unwrap();
        let stereo = &source.samples[frame * 2..frame * 2 + 2];
        let mut l = [0.0];
        let mut r = [0.0];
        reference
            .process_buses(
                &[float_au::AuInputBus {
                    channels: 2,
                    left: Some(&stereo[..1]),
                    right: Some(&stereo[1..]),
                }],
                &mut [float_au::AuOutputBus {
                    channels: 2,
                    left: &mut l,
                    right: &mut r,
                }],
            )
            .unwrap();
        expected.extend([l[0], r[0]]);
    }
    m1_self_clap_callback_check(&actual.samples, &expected, 2048);
    let difference: f64 = actual.samples[256..]
        .iter()
        .zip(&source.samples[..3840])
        .map(|(w, d)| (w - d).powi(2) as f64)
        .sum();
    assert!(difference > 1e-5, "native effect must be wet, not dry PDC");
    let graph = service.runtime.published_graph_for_test();
    let processors = graph.offline_processors(None);
    assert_eq!(processors.len(), if prefix_lag == 0 { 1 } else { 2 });
    assert!(!processors.last().unwrap().1.accepts_midi());
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for callback in 0..12 {
        let before = counters(&processors);
        let mut output = [0.0; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_one_ready_packet(&processors, &before, "MIDI+native FX", false);
        m1_self_clap_callback_check(
            &output,
            &expected[callback * 256..callback * 256 + 256],
            128,
        );
        if prefix_lag != 0 {
            let (_, events) = processors[0].1.published_midi_events_for_test();
            let expected_notes = [
                (400, [0x90, 60, 100]),
                (500, [0x80, 60, 0]),
                (520, [0x90, 67, 95]),
                (570, [0x80, 67, 0]),
            ]
            .into_iter()
            .filter(|(at, _)| *at >= callback * 128 && *at < (callback + 1) * 128)
            .map(|(at, data)| ((at - callback * 128) as u32, data))
            .collect::<Vec<_>>();
            let setup = events
                .iter()
                .filter(|e| !matches!(e.data[0] & 0xf0, 0x80 | 0x90))
                .map(|e| (e.sample_offset, e.data))
                .collect::<Vec<_>>();
            assert_eq!(
                setup,
                if callback == 0 {
                    vec![
                        (0, [0xb0, 101, 0]),
                        (0, [0xb0, 100, 0]),
                        (0, [0xb0, 6, 2]),
                        (0, [0xb0, 38, 0]),
                        (0, [0xb0, 101, 127]),
                        (0, [0xb0, 100, 127]),
                        (0, [0xe0, 0, 64]),
                        (0, [0xd0, 0, 0]),
                    ]
                } else {
                    vec![]
                },
                "initial channel controls only"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e.data[0] & 0xf0, 0x80 | 0x90))
                    .map(|e| (e.sample_offset, e.data))
                    .collect::<Vec<_>>(),
                expected_notes,
                "real SDK instrument note contract"
            );
        }
        let parameters = processors
            .last()
            .unwrap()
            .1
            .published_parameter_events_for_test();
        let first = (callback * 128).max(prefix_lag);
        assert_eq!(
            parameters.len(),
            (callback * 128 + 128).saturating_sub(first)
        );
        for event in parameters {
            let content = callback * 128 + event.sample_offset as usize - prefix_lag;
            assert!((event.sample_offset as usize) < 128);
            assert_eq!(
                event.value,
                if content < 479 {
                    16000.0
                } else if content < 511 {
                    100.0
                } else {
                    5000.0
                },
                "post-FX retained prefix PDC parameter contract"
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    drop(rt);
    drop(processors);
    drop(graph);
    service.shutdown().unwrap();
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
