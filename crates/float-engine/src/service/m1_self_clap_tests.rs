use super::*;

mod music_foreign_formats_tests {
    include!("music_foreign_formats_tests.rs");
}
use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, MediaAsset, MediaStorageMode, MixerState, PluginId, ProjectId, ProjectMeta,
    SampleTime, StretchMode, TempoMap, TimeSignature, Track, TrackKind, TrackMixState,
};
use float_dsp::StereoProcessor;

const M1_SELF_CLAP_FRAMES: usize = 1024;
const M1_SELF_CLAP_START: usize = 137;
const M1_SELF_CLAP_END: usize = 769;
const M1_SELF_CLAP_SEED: [(&str, f64); 4] = [
    ("low_gain_db", -3.0),
    ("mid_gain_db", 4.0),
    ("mid_frequency_hz", 730.0),
    ("high_gain_db", -2.0),
];

fn m1_self_clap_source(n: usize) -> [f32; 2] {
    [
        0.125_f32 + (n % 257) as f32 / 2048.0_f32,
        -0.25_f32 + ((3 * n + 7) % 251) as f32 / 4096.0_f32,
    ]
}

fn m1_self_clap_fixture() -> (Project, PlaybackMedia, InstanceId) {
    assert!(
        crate::graph::self_clap_binary_path().is_some(),
        "build the self-CLAP fixture before running these tests"
    );
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xc102));
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xc103));
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let mut eq = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "m1 self CLAP EQ",
        0,
    );
    for (name, value) in M1_SELF_CLAP_SEED {
        eq.set_param(name.into(), value);
    }
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xc105)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(M1_SELF_CLAP_FRAMES as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id,
                SampleTime::ZERO,
                M1_SELF_CLAP_FRAMES as i64,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xc106)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                audio,
                TrackKind::Audio,
                "m1 self CLAP audio",
                vec![clip],
                vec![eq],
                vec![],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::with_sends(Some(master), vec![]),
        vec![MediaAsset::new(
            media_id,
            None,
            "m1-self-clap-audio",
            "m1-self-clap-hash",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(
            (0..M1_SELF_CLAP_FRAMES)
                .flat_map(m1_self_clap_source)
                .collect::<Vec<_>>(),
            2,
            48_000,
        )
        .unwrap(),
    )]);
    (project, media, instance)
}

fn m1_self_clap_reference(start: usize, end: usize) -> Vec<f32> {
    let mut eq = float_dsp::ThreeBandEq::new(48_000);
    for (name, value) in M1_SELF_CLAP_SEED {
        assert!(eq.set_parameter(name, value));
    }
    let mut expected = Vec::with_capacity((end - start) * 2);
    for n in 0..end {
        let mut frame = m1_self_clap_source(n);
        eq.process_stereo(&mut frame);
        if n >= start {
            expected.extend_from_slice(&frame);
        }
    }
    expected
}

#[test]
fn m1_self_clap_legacy_public_render_matches_independent_eq() {
    let (project, media, instance) = m1_self_clap_fixture();
    let service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    assert_eq!(service.live_clap_instances(), vec![instance]);
    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    let expected = m1_self_clap_reference(M1_SELF_CLAP_START, M1_SELF_CLAP_END);
    assert_eq!(
        rendered.samples.len(),
        (M1_SELF_CLAP_END - M1_SELF_CLAP_START) * 2
    );
    assert_eq!(rendered.samples.len(), expected.len());
    for (sample, (actual, expected)) in rendered.samples.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "frame {} channel {}: actual {actual}, expected {expected}",
            sample / 2,
            sample % 2
        );
    }
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        let states = graph.capture_external_plugin_states().states;
        assert_eq!(states.len(), 1, "offline graph requires one real self-EQ");
        assert_eq!(states[0].0, instance);
        let state: serde_json::Value = serde_json::from_slice(&states[0].1).unwrap();
        for (name, value) in M1_SELF_CLAP_SEED {
            assert_eq!(state[name], value, "real self-EQ parameter {name}");
        }
    }
    service.shutdown().unwrap();
}

#[test]
fn m1_self_clap_semantic_public_render_matches_independent_eq() {
    let (project, media, instance) = m1_self_clap_fixture();
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xc102));
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let directory = tempfile::tempdir().unwrap();
    service.compiler =
        GraphCompiler::with_project_dir(directory.path()).with_semantic_self_clap_profile();
    assert_eq!(service.live_clap_instances(), vec![instance]);
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.self_clap_contract_for_test());
    let initial_chain = initial.inline_clap_identity_for_test(instance).unwrap();
    assert_eq!(initial_chain.1, 0);
    assert_eq!(
        initial.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert_eq!(initial.track_latency_plan(audio), Some((0, 0)));
    assert_eq!(initial.track_latency_plan(master), Some((0, 0)));

    let prepared = service
        .compiler
        .compile(service.project(), &service.media, 1)
        .unwrap();
    assert!(prepared.self_clap_contract_for_test());
    let prepared_chain = prepared.inline_clap_identity_for_test(instance).unwrap();
    assert_eq!(prepared_chain.1, 0);
    assert_ne!(prepared_chain.0, initial_chain.0);
    assert_eq!(
        prepared.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert!(prepared.semantic_model_eq_for_test(&initial));
    assert_eq!(prepared.track_latency_plan(audio), Some((0, 0)));
    assert_eq!(prepared.track_latency_plan(master), Some((0, 0)));
    let states = prepared.capture_external_plugin_states().states;
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].0, instance);

    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    let expected = m1_self_clap_reference(M1_SELF_CLAP_START, M1_SELF_CLAP_END);
    assert_eq!(rendered.samples.len(), expected.len());
    for (sample, (actual, expected)) in rendered.samples.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "frame {} channel {}: actual {actual}, expected {expected}",
            sample / 2,
            sample % 2
        );
    }
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.self_clap_contract_for_test());
        let offline_chain = graph.inline_clap_identity_for_test(instance).unwrap();
        assert_eq!(offline_chain.1, 0);
        assert_ne!(offline_chain.0, initial_chain.0);
        assert_ne!(offline_chain.0, prepared_chain.0);
        assert_eq!(graph.semantic_instance_latency_for_test(instance), Some(0));
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(graph.track_latency_plan(audio), Some((0, 0)));
        assert_eq!(graph.track_latency_plan(master), Some((0, 0)));
        let states = graph.capture_external_plugin_states().states;
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].0, instance);
        let state: serde_json::Value = serde_json::from_slice(&states[0].1).unwrap();
        for (name, value) in M1_SELF_CLAP_SEED {
            assert_eq!(state[name], value, "real self-EQ parameter {name}");
        }
    }
    let repeated = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert_eq!(repeated.samples, rendered.samples);
    assert!(repeated.warnings.is_empty());
    let block = service.compiler.max_block_frames() / 2;
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.generation() > initial.generation());
    assert!(published.self_clap_contract_for_test());
    assert_eq!(
        published.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert_eq!(
        published.inline_clap_identity_for_test(instance).unwrap().1,
        0
    );
    assert!(published.semantic_model_eq_for_test(&initial));
    assert_eq!(published.track_latency_plan(audio), Some((0, 0)));
    assert_eq!(published.track_latency_plan(master), Some((0, 0)));
    assert_eq!(service.live_clap_instances(), vec![instance]);
    drop(published);
    drop(initial);
    service.shutdown().unwrap();
}

#[test]
fn m1_self_clap_semantic_bus_pan_refuses_foreign_processor() {
    let (project, media, _) = m1_self_clap_fixture();
    assert!(matches!(
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "foreign processor",
                ..
            }
        ))
    ));
}

#[test]
fn m1_self_clap_two_serial_members_match_independent_eqs() {
    let (base, media, first) = m1_self_clap_fixture();
    let second = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc108));
    let mut effect = EffectInstance::new(
        second,
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "second self EQ",
        1,
    );
    for (name, value) in M1_SELF_CLAP_SEED {
        effect.set_param(name.into(), value);
    }
    let audio = &base.tracks()[0];
    let mut chain = audio.chain().to_vec();
    chain.push(effect);
    let track = Track::from_parts(
        audio.id(),
        TrackKind::Audio,
        audio.name(),
        audio.clips().to_vec(),
        chain,
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        vec![track, base.tracks()[1].clone()],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let graph = service.runtime.published_graph_for_test();
    assert!(graph.self_clap_contract_for_test());
    for instance in [first, second] {
        assert_eq!(graph.inline_clap_identity_for_test(instance).unwrap().1, 0);
        assert_eq!(graph.semantic_instance_latency_for_test(instance), Some(0));
    }
    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty());
    let mut eq_a = float_dsp::ThreeBandEq::new(48_000);
    let mut eq_b = float_dsp::ThreeBandEq::new(48_000);
    for (name, value) in M1_SELF_CLAP_SEED {
        assert!(eq_a.set_parameter(name, value));
        assert!(eq_b.set_parameter(name, value));
    }
    let mut expected = Vec::new();
    for n in 0..M1_SELF_CLAP_END {
        let mut frame = m1_self_clap_source(n);
        eq_a.process_stereo(&mut frame);
        eq_b.process_stereo(&mut frame);
        if n >= M1_SELF_CLAP_START {
            expected.extend_from_slice(&frame);
        }
    }
    assert_eq!(
        rendered.samples.len(),
        (M1_SELF_CLAP_END - M1_SELF_CLAP_START) * 2
    );
    m1_self_clap_callback_check(
        &rendered.samples,
        &expected,
        M1_SELF_CLAP_END - M1_SELF_CLAP_START,
    );
    drop(graph);
    service.shutdown().unwrap();
}

// Keep the calibration fixture above short; callback history needs enough source
// to cover warm-up, all three history moves, and the complete transition tails.
fn m1_self_clap_callback_fixture() -> (Project, PlaybackMedia) {
    const FRAMES: usize = 8192;
    let (base, _, _) = m1_self_clap_fixture();
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xc103));
    let audio = &base.tracks()[0];
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xc105)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(FRAMES as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        audio.id(),
        TrackKind::Audio,
        audio.name(),
        vec![clip],
        audio.chain().to_vec(),
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        vec![track, base.tracks()[1].clone()],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(
            (0..FRAMES)
                .flat_map(m1_self_clap_source)
                .collect::<Vec<_>>(),
            2,
            48_000,
        )
        .unwrap(),
    )]);
    (project, media)
}

fn m1_self_clap_callback_process(rt: &mut RtProcessor, frames: usize) -> Vec<f32> {
    let mut output = vec![0.0; frames * 2];
    let mut at = 0;
    let chunks = [1, 37, 128, 19, 63];
    let mut i = 0;
    while at < frames {
        let count = chunks[i % chunks.len()].min(frames - at);
        rt.process(&mut output[at * 2..(at + count) * 2]);
        at += count;
        i += 1;
    }
    output
}

fn m1_self_clap_callback_check(actual: &[f32], expected: &[f32], frames: usize) {
    assert_eq!(actual.len(), frames * 2);
    assert_eq!(expected.len(), frames * 2);
    for (i, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "frame {} channel {}: actual {actual}, expected {expected}",
            i / 2,
            i % 2
        );
    }
}

fn m1_self_clap_callback_setup() -> (tempfile::TempDir, EngineService, RtProcessor, Vec<f32>) {
    let (project, media) = m1_self_clap_callback_fixture();
    let directory = tempfile::tempdir().unwrap();
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    // The immutable self-CLAP chain skips edit-time state capture.
    service.compiler =
        GraphCompiler::with_project_dir(directory.path()).with_semantic_self_clap_profile();
    let graph = service.runtime.published_graph_for_test();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    assert!(graph.self_clap_contract_for_test());
    assert_eq!(graph.semantic_instance_latency_for_test(instance), Some(0));
    assert_eq!(graph.inline_clap_identity_for_test(instance).unwrap().1, 0);
    assert_eq!(
        graph.track_latency_plan(TrackId::from_uuid(uuid::Uuid::from_u128(0xc101))),
        Some((0, 0))
    );
    assert_eq!(
        graph.track_latency_plan(TrackId::from_uuid(uuid::Uuid::from_u128(0xc102))),
        Some((0, 0))
    );
    let reference = m1_self_clap_reference(0, 8192);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    m1_self_clap_callback_check(
        &m1_self_clap_callback_process(&mut rt, 1200),
        &reference[..2400],
        1200,
    );
    assert_eq!(
        rt.active_graph_for_test()
            .unwrap()
            .inline_clap_identity_for_test(instance),
        graph.inline_clap_identity_for_test(instance)
    );
    (directory, service, rt, reference)
}

fn m1_self_clap_history_case(gain_edit: bool, last_operation: usize) {
    let (_directory, mut service, mut rt, reference) = m1_self_clap_callback_setup();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let track = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let chain = rt
        .active_graph_for_test()
        .unwrap()
        .inline_clap_identity_for_test(instance)
        .unwrap();
    let gain = 10.0_f64.powf(-6.0 / 20.0) as f32;
    let mut frame = 1200;
    let mut prior_gain = 1.0_f32;
    for operation in 0..=last_operation {
        assert!(service.transport().is_playing());
        match operation {
            0 => {
                let command = if gain_edit {
                    Command::SetTrackParam(float_core::SetTrackParam {
                        track,
                        value: float_core::TrackParam::Volume(Db::new(-6.0).unwrap()),
                    })
                } else {
                    Command::RenameTrack(float_core::RenameTrack {
                        track,
                        name: "Renamed audio".into(),
                    })
                };
                service
                    .apply_batch(
                        Batch::new("self CLAP history", vec![command]),
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        let published = service.runtime.published_graph_for_test();
        assert!(published.self_clap_contract_for_test());
        assert_eq!(
            published.semantic_instance_latency_for_test(instance),
            Some(0)
        );
        assert_eq!(
            published.inline_clap_identity_for_test(instance),
            Some(chain)
        );
        assert_eq!(
            rt.active_graph_for_test()
                .unwrap()
                .inline_clap_identity_for_test(instance),
            Some(chain)
        );
        assert!(service.transport().is_playing());
        let next_gain = if gain_edit && operation != 1 {
            gain
        } else {
            1.0
        };
        let prior = [
            reference[(frame - 1) * 2] * prior_gain,
            reference[(frame - 1) * 2 + 1] * prior_gain,
        ];
        let mut expected = reference[frame * 2..(frame + 1232) * 2].to_vec();
        for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
            for ch in 0..2 {
                let next = pair[ch] * next_gain;
                pair[ch] = if i < 720 {
                    prior[ch] + (next - prior[ch]) * (i as f32 / 720.0)
                } else {
                    next
                };
            }
        }
        // A newly initialized processor at the current source position and a
        // repeated previous output must both differ from the warmed tail.
        let mut fresh = float_dsp::ThreeBandEq::new(48_000);
        for (name, value) in M1_SELF_CLAP_SEED {
            assert!(fresh.set_parameter(name, value));
        }
        let mut fresh_frame = m1_self_clap_source(frame + 720);
        fresh.process_stereo(&mut fresh_frame);
        assert!(
            (0..2).any(|ch| (fresh_frame[ch] * next_gain - expected[720 * 2 + ch]).abs() > 1.0e-6)
        );
        assert!((0..2).any(|ch| (prior[ch] - expected[720 * 2 + ch]).abs() > 1.0e-6));
        m1_self_clap_callback_check(
            &m1_self_clap_callback_process(&mut rt, 1232),
            &expected,
            1232,
        );
        assert_eq!(
            rt.active_graph_for_test()
                .unwrap()
                .inline_clap_identity_for_test(instance),
            Some(chain)
        );
        frame += 1232;
        prior_gain = next_gain;
    }
}

#[test]
fn m1_self_clap_callback_rename_preserves_history() {
    m1_self_clap_history_case(false, 0);
}
#[test]
fn m1_self_clap_callback_rename_undo_preserves_history() {
    m1_self_clap_history_case(false, 1);
}
#[test]
fn m1_self_clap_callback_rename_redo_preserves_history() {
    m1_self_clap_history_case(false, 2);
}
#[test]
fn m1_self_clap_callback_gain_preserves_history() {
    m1_self_clap_history_case(true, 0);
}
#[test]
fn m1_self_clap_callback_gain_undo_preserves_history() {
    m1_self_clap_history_case(true, 1);
}
#[test]
fn m1_self_clap_callback_gain_redo_preserves_history() {
    m1_self_clap_history_case(true, 2);
}

#[test]
fn m1_self_clap_callback_unadopted_rename_then_undo_preserves_history() {
    let (_directory, mut service, mut rt, reference) = m1_self_clap_callback_setup();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let graph_a = service.runtime.published_graph_for_test();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let chain = graph_a.inline_clap_identity_for_test(instance).unwrap();
    assert_eq!(chain.1, 0);
    assert_eq!(
        graph_a.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    assert!(service.transport().is_playing());
    service
        .apply_batch(
            Batch::new(
                "rename before adoption",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: TrackId::from_uuid(uuid::Uuid::from_u128(0xc101)),
                    name: "Renamed audio".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let graph_b = service.runtime.published_graph_for_test();
    assert_eq!(graph_b.inline_clap_identity_for_test(instance), Some(chain));
    assert!(!std::ptr::eq(&*graph_a, &*graph_b));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    service.undo(&policy, true).unwrap();
    let graph_c = service.runtime.published_graph_for_test();
    assert!(graph_c.self_clap_contract_for_test());
    assert_eq!(
        graph_c.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert_eq!(graph_c.inline_clap_identity_for_test(instance), Some(chain));
    assert!(graph_c.generation() > graph_b.generation());
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    assert!(service.transport().is_playing());
    let prior = [reference[2398], reference[2399]];
    let mut expected = reference[2400..(1200 + 1232) * 2].to_vec();
    for (i, pair) in expected.chunks_exact_mut(2).enumerate().take(720) {
        for ch in 0..2 {
            pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * (i as f32 / 720.0);
        }
    }
    m1_self_clap_callback_check(
        &m1_self_clap_callback_process(&mut rt, 1232),
        &expected,
        1232,
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_c));
    assert_eq!(
        rt.active_graph_for_test()
            .unwrap()
            .inline_clap_identity_for_test(instance),
        Some(chain)
    );
}

#[derive(Clone, Copy)]
enum M1Refusal {
    Parameter(&'static str, f64),
    Bypass,
    Foreign,
    Automation,
    Stale,
    NonFinite,
    Preview,
    Event,
}

fn m1_self_clap_public_refusal(kind: M1Refusal) {
    let (_directory, mut service, mut rt, reference) = m1_self_clap_callback_setup();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let track = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.bus.register_effects([PluginId {
        backend: PluginBackendKind::Clap,
        id: "foreign.test.effect".into(),
    }]);
    assert!(service.transport().is_playing());
    service
        .apply_batch(
            Batch::new(
                "redo branch",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "redo branch".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    assert!(service.bus.history_cursor() < service.bus.history().len());
    service.render_current(0, 128).unwrap();
    let prepared = service
        .compiler
        .compile(service.project(), &service.media, 999)
        .unwrap();
    assert!(prepared.self_clap_contract_for_test());
    assert_eq!(
        prepared.semantic_instance_latency_for_test(instance),
        Some(0)
    );
    assert_ne!(
        prepared.inline_clap_identity_for_test(instance),
        service
            .runtime
            .published_graph_for_test()
            .inline_clap_identity_for_test(instance)
    );
    assert!(service.transport().is_playing());
    let prior = [reference[2398], reference[2399]];
    let mut transition = reference[2400..(1200 + 1232) * 2].to_vec();
    for (i, pair) in transition.chunks_exact_mut(2).enumerate().take(720) {
        for ch in 0..2 {
            pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * (i as f32 / 720.0);
        }
    }
    m1_self_clap_callback_check(
        &m1_self_clap_callback_process(&mut rt, 1232),
        &transition,
        1232,
    );
    assert!(service.transport().is_playing());
    service.capture_touched_instances = Some(std::collections::HashSet::from([instance]));
    let published = service.runtime.published_graph_for_test();
    let history = service.bus.shared_history();
    let frame = 2432;
    macro_rules! snapshot {
        () => {{
            let queue = {
                let sender = service.event_sender();
                assert_eq!(sender.snapshot_for_test().fifo_occupied, 0);
                (
                    sender.snapshot_for_test(),
                    sender.available_slots(),
                    sender.is_empty(),
                    sender.can_send_committed_batch(1),
                    sender.has_pending_for(instance),
                )
            };
            let offline = service.offline_graph.lock().unwrap();
            let offline = &offline.as_ref().unwrap().graph;
            let active = rt.active_graph_for_test().unwrap();
            let current = service.runtime.published_graph_for_test();
            assert!(current.self_clap_contract_for_test());
            assert!(active.self_clap_contract_for_test());
            assert!(offline.self_clap_contract_for_test());
            assert_eq!(
                current.semantic_instance_latency_for_test(instance),
                Some(0)
            );
            assert_eq!(active.semantic_instance_latency_for_test(instance), Some(0));
            assert_eq!(
                offline.semantic_instance_latency_for_test(instance),
                Some(0)
            );
            (
                (
                    float_persist::serialize_project_json(
                        service.project(),
                        service.bus.revision(),
                        "test",
                    )
                    .unwrap(),
                    service.bus.revision(),
                    service.bus.history().to_vec(),
                    service.bus.history_cursor(),
                ),
                (
                    service.next_generation,
                    service.runtime.graph_generation(),
                    service.capture_touched_instances.clone(),
                    queue.0,
                    queue.1,
                    queue.2,
                    queue.3,
                    queue.4,
                    service.runtime.live_external_instances(),
                    service.live_clap_instances(),
                ),
                (
                    offline as *const _,
                    offline.prepared_contract_identity_for_test(),
                    offline.semantic_bytes_for_test(),
                    offline.latency_plan_bytes_for_test(),
                    offline.inline_clap_identity_for_test(instance),
                ),
                (
                    std::ptr::from_ref::<CompiledGraph>(&*current),
                    current.prepared_contract_identity_for_test(),
                    current.semantic_bytes_for_test(),
                    current.latency_plan_bytes_for_test(),
                    current.inline_clap_identity_for_test(instance),
                ),
                (
                    active as *const _,
                    active.prepared_contract_identity_for_test(),
                    active.semantic_bytes_for_test(),
                    active.latency_plan_bytes_for_test(),
                    active.inline_clap_identity_for_test(instance),
                ),
                (
                    prepared.prepared_contract_identity_for_test(),
                    prepared.semantic_bytes_for_test(),
                    prepared.latency_plan_bytes_for_test(),
                    prepared.inline_clap_identity_for_test(instance),
                ),
            )
        }};
    }
    macro_rules! unchanged {
        ($before:expr) => {{
            assert_eq!(snapshot!(), $before);
            assert!(Arc::ptr_eq(&history, &service.bus.shared_history()));
            assert!(std::ptr::eq::<CompiledGraph>(
                &*published,
                &*service.runtime.published_graph_for_test()
            ));
            assert!(service.transport().is_playing());
            m1_self_clap_callback_check(
                &m1_self_clap_callback_process(&mut rt, 128),
                &reference[frame * 2..(frame + 128) * 2],
                128,
            );
            assert!(service.transport().is_playing());
        }};
    }
    let before = snapshot!();
    let command = match kind {
        M1Refusal::Parameter(name, value) => Some((
            "parameter",
            Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: name.into(),
                value,
            }),
            "self-CLAP program change",
        )),
        M1Refusal::Bypass => Some((
            "bypass",
            Command::SetEffectEnabled(float_core::SetEffectEnabled {
                instance,
                enabled: false,
            }),
            "bypassed processor",
        )),
        M1Refusal::Foreign => Some((
            "foreign insertion",
            Command::InsertEffect(float_core::InsertEffect {
                track,
                instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xc107)),
                plugin_id: "clap:foreign.test.effect".into(),
                at: 1,
            }),
            "foreign processor",
        )),
        M1Refusal::Automation => Some((
            "active automation",
            Command::AddAutomationPoint(float_core::AddAutomationPoint {
                target: format!("track:{}:pan", track.as_uuid()),
                at: ClipPlacement::Absolute {
                    start: SampleTime::new(200).unwrap(),
                },
                value: 0.2,
                curve: Some(float_core::CurveShape::Hold),
            }),
            "active automation",
        )),
        _ => None,
    };
    if let Some((label, command, expected_feature)) = command {
        let result = service.apply_batch(
            Batch::new(label, vec![command]),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        assert!(
            matches!(result, Err(EngineServiceError::Graph(GraphCompileError::UnsupportedProfile { feature, .. })) if feature == expected_feature),
            "{label}: {result:?}"
        );
    } else {
        match kind {
            M1Refusal::Stale => {
                let result = service.apply_batch_at_revision(
                    Batch::new(
                        "stale revision",
                        vec![Command::RenameTrack(float_core::RenameTrack {
                            track,
                            name: "stale".into(),
                        })],
                    ),
                    float_core::ProjectRevision::new(service.bus.revision().get() + 1),
                    service_user_context(2, policy.clone()).with_confirmation(true),
                );
                assert!(matches!(
                    result,
                    Err(EngineServiceError::Command(
                        float_core::CommandError::StaleDraft { .. }
                    ))
                ));
            }
            M1Refusal::NonFinite => {
                let result = service.apply_batch(
                    Batch::new(
                        "non-finite parameter",
                        vec![Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "low_gain_db".into(),
                            value: f64::NAN,
                        })],
                    ),
                    service_user_context(2, policy.clone()).with_confirmation(true),
                );
                assert!(matches!(
                    result,
                    Err(EngineServiceError::Command(float_core::CommandError::Clip(
                        float_core::ClipModelError::NonFiniteValue { .. }
                    )))
                ));
            }
            M1Refusal::Preview => {
                assert!(!service.preview_effect_parameter(instance, "low_gain_db", 2.0))
            }
            M1Refusal::Event => {
                let event = crate::BlockEvent {
                    sample_offset: 0,
                    event: crate::RtEvent::SetPluginParam {
                        instance,
                        parameter: crate::RtPluginParameter::ClapParamId(0),
                        value: 2.0,
                        write: crate::AutomationWrite::Touch,
                    },
                };
                assert_eq!(
                    service.event_sender().send(128, event),
                    Err(crate::EventQueueError::UnsupportedProfile)
                );
            }
            _ => unreachable!(),
        }
    }
    unchanged!(before);
    assert!(service.bus.history_cursor() < service.bus.history().len());
}

#[test]
fn m1_self_clap_refusal_low_gain_graph() {
    m1_self_clap_public_refusal(M1Refusal::Parameter("low_gain_db", 2.0));
}
#[test]
fn m1_self_clap_refusal_mid_gain_graph() {
    m1_self_clap_public_refusal(M1Refusal::Parameter("mid_gain_db", 2.0));
}
#[test]
fn m1_self_clap_refusal_mid_frequency_graph() {
    m1_self_clap_public_refusal(M1Refusal::Parameter("mid_frequency_hz", 1000.0));
}
#[test]
fn m1_self_clap_refusal_high_gain_graph() {
    m1_self_clap_public_refusal(M1Refusal::Parameter("high_gain_db", 2.0));
}
#[test]
fn m1_self_clap_refusal_bypass_graph() {
    m1_self_clap_public_refusal(M1Refusal::Bypass);
}
#[test]
fn m1_self_clap_refusal_foreign_graph() {
    m1_self_clap_public_refusal(M1Refusal::Foreign);
}
#[test]
fn m1_self_clap_refusal_automation_graph() {
    m1_self_clap_public_refusal(M1Refusal::Automation);
}
#[test]
fn m1_self_clap_refusal_stale_core() {
    m1_self_clap_public_refusal(M1Refusal::Stale);
}
#[test]
fn m1_self_clap_refusal_nonfinite_core() {
    m1_self_clap_public_refusal(M1Refusal::NonFinite);
}
#[test]
fn m1_self_clap_refusal_preview() {
    m1_self_clap_public_refusal(M1Refusal::Preview);
}
#[test]
fn m1_self_clap_refusal_event() {
    m1_self_clap_public_refusal(M1Refusal::Event);
}

fn m1_self_clap_unrelated_source(n: usize) -> [f32; 2] {
    [
        0.01 + (n % 31) as f32 / 8192.0,
        -0.02 + (n % 17) as f32 / 16384.0,
    ]
}

fn m1_self_clap_pdc_fixture() -> (Project, PlaybackMedia, InstanceId) {
    let (base, mut media) = m1_self_clap_callback_fixture();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let other = TrackId::from_uuid(uuid::Uuid::from_u128(0xc110));
    let other_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xc111));
    let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc112));
    let mut limiter = EffectInstance::new(
        limiter_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "unrelated limiter",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xc113)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(8192).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(other_media, SampleTime::ZERO, 8192, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let other_track = Track::from_parts(
        other,
        TrackKind::Audio,
        "U",
        vec![clip],
        vec![limiter],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        vec![
            base.tracks()[0].clone(),
            other_track,
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        {
            let mut pool = base.pool().to_vec();
            pool.push(MediaAsset::new(
                other_media,
                None,
                "unrelated",
                "unrelated-hash",
                MediaStorageMode::CopiedOriginal,
            ));
            pool
        },
    )
    .unwrap();
    media.insert(
        other_media,
        float_media::MediaBuffer::new(
            (0..8192)
                .flat_map(m1_self_clap_unrelated_source)
                .collect::<Vec<_>>(),
            2,
            48_000,
        )
        .unwrap(),
    );
    (project, media, instance)
}

#[test]
fn m1_self_clap_two_tracks_with_unrelated_limiter_global_pdc() {
    let (project, media, instance) = m1_self_clap_pdc_fixture();
    let other = TrackId::from_uuid(uuid::Uuid::from_u128(0xc110));
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let graph = service.runtime.published_graph_for_test();
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    assert!(graph.self_clap_contract_for_test());
    assert_eq!(graph.inline_clap_identity_for_test(instance).unwrap().1, 0);
    assert_eq!(graph.semantic_instance_latency_for_test(instance), Some(0));
    assert_eq!(graph.track_latency_plan(audio), Some((0, 0)));
    assert_eq!(graph.track_latency_plan(other), Some((0, 96)));
    assert_eq!(graph.main_output_delay_frames_for_test(audio), Some(96));
    assert_eq!(graph.main_output_delay_frames_for_test(other), Some(0));
    assert_eq!(graph.render_audit().endpoint_lag_frames, Some(96));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let actual = m1_self_clap_callback_process(&mut rt, 800);
    let eq = m1_self_clap_reference(0, 704);
    let mut expected = vec![0.0; 800 * 2];
    // Both paths reach the master at physical frame n + 96. U stays below
    // the limiter ceiling, so its gain remains exactly unity.
    for n in 0..704 {
        let u = m1_self_clap_unrelated_source(n);
        for ch in 0..2 {
            expected[(n + 96) * 2 + ch] = eq[n * 2 + ch] + u[ch];
        }
    }
    m1_self_clap_callback_check(&actual, &expected, 800);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum M1PdcEdit {
    Metadata,
    Gain,
    Pan,
}

fn m1_self_clap_pdc_callback_history_case(edit: M1PdcEdit, last_operation: usize) {
    let (project, media, instance) = m1_self_clap_pdc_fixture();
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let other = TrackId::from_uuid(uuid::Uuid::from_u128(0xc110));
    let assert_plan = |graph: &CompiledGraph| {
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.semantic_instance_latency_for_test(instance), Some(0));
        assert_eq!(graph.track_latency_plan(audio), Some((0, 0)));
        assert_eq!(graph.track_latency_plan(other), Some((0, 96)));
        assert_eq!(graph.main_output_delay_frames_for_test(audio), Some(96));
        assert_eq!(graph.main_output_delay_frames_for_test(other), Some(0));
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(96));
    };
    let initial = service.runtime.published_graph_for_test();
    assert_plan(&initial);
    let chain = initial.inline_clap_identity_for_test(instance).unwrap();
    assert_eq!(chain.1, 0);
    let eq = m1_self_clap_reference(0, 8192 - 96);
    let mut reference = vec![0.0; 8192 * 2];
    for n in 0..8192 - 96 {
        let u = m1_self_clap_unrelated_source(n);
        for ch in 0..2 {
            reference[(n + 96) * 2 + ch] = eq[n * 2 + ch] + u[ch];
        }
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    m1_self_clap_callback_check(
        &m1_self_clap_callback_process(&mut rt, 1200),
        &reference[..2400],
        1200,
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*initial));
    drop(initial);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let mut frame = 1200;
    let gain = 10.0_f64.powf(-6.0 / 20.0) as f32;
    let mut factors = vec![(0_usize, [1.0_f32, 1.0_f32])];
    for operation in 0..=last_operation {
        assert!(service.transport().is_playing());
        let old = service.runtime.published_graph_for_test();
        assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*old));
        match operation {
            0 => {
                let command = match edit {
                    M1PdcEdit::Metadata => Command::RenameTrack(float_core::RenameTrack {
                        track: audio,
                        name: "Renamed audio".into(),
                    }),
                    M1PdcEdit::Gain => Command::SetTrackParam(float_core::SetTrackParam {
                        track: audio,
                        value: float_core::TrackParam::Volume(Db::new(-6.0).unwrap()),
                    }),
                    M1PdcEdit::Pan => Command::SetTrackParam(float_core::SetTrackParam {
                        track: audio,
                        value: float_core::TrackParam::Pan(float_core::Pan::new(0.4).unwrap()),
                    }),
                };
                service
                    .apply_batch(
                        Batch::new("PDC history", vec![command]),
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        let published = service.runtime.published_graph_for_test();
        assert_plan(&published);
        assert_eq!(
            published.inline_clap_identity_for_test(instance),
            Some(chain)
        );
        assert_eq!(
            published.semantic_model_eq_for_test(&old),
            edit == M1PdcEdit::Metadata
        );
        assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*old));
        assert_plan(rt.active_graph_for_test().unwrap());
        assert_eq!(
            rt.active_graph_for_test()
                .unwrap()
                .inline_clap_identity_for_test(instance),
            Some(chain)
        );
        assert!(service.transport().is_playing());
        let accepted_factors = if operation == 1 {
            [1.0, 1.0]
        } else {
            match edit {
                M1PdcEdit::Metadata => [1.0, 1.0],
                M1PdcEdit::Gain => [gain, gain],
                M1PdcEdit::Pan => [1.0_f32 - 0.4_f32, 1.0],
            }
        };
        factors.push((frame, accepted_factors));
        // The delay contains samples rendered with the factors at their input time.
        let signal = |physical: usize, ch: usize| -> f32 {
            if physical < 96 {
                return 0.0;
            }
            let source = physical - 96;
            let accepted_factors = factors
                .iter()
                .rev()
                .find(|(time, _)| *time <= source)
                .unwrap()
                .1;
            eq[source * 2 + ch] * accepted_factors[ch] + m1_self_clap_unrelated_source(source)[ch]
        };
        let prior = [signal(frame - 1, 0), signal(frame - 1, 1)];
        let mut expected = vec![0.0; 1232 * 2];
        for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
            for ch in 0..2 {
                let next = signal(frame + i, ch);
                pair[ch] = if i < 720 {
                    prior[ch] + (next - prior[ch]) * (i as f32 / 720.0)
                } else {
                    next
                };
            }
        }
        m1_self_clap_callback_check(
            &m1_self_clap_callback_process(&mut rt, 1232),
            &expected,
            1232,
        );
        let active = rt.active_graph_for_test().unwrap();
        assert!(std::ptr::eq(active, &*published));
        assert_plan(active);
        assert_eq!(active.inline_clap_identity_for_test(instance), Some(chain));
        assert!(service.transport().is_playing());
        frame += 1232;
    }
}

#[test]
fn m1_self_clap_pdc_callback_metadata_edit() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Metadata, 0);
}
#[test]
fn m1_self_clap_pdc_callback_metadata_undo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Metadata, 1);
}
#[test]
fn m1_self_clap_pdc_callback_metadata_redo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Metadata, 2);
}
#[test]
fn m1_self_clap_pdc_callback_gain_edit() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Gain, 0);
}
#[test]
fn m1_self_clap_pdc_callback_gain_undo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Gain, 1);
}
#[test]
fn m1_self_clap_pdc_callback_gain_redo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Gain, 2);
}

#[test]
fn m1_self_clap_pdc_callback_pan_edit() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Pan, 0);
}
#[test]
fn m1_self_clap_pdc_callback_pan_undo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Pan, 1);
}
#[test]
fn m1_self_clap_pdc_callback_pan_redo() {
    m1_self_clap_pdc_callback_history_case(M1PdcEdit::Pan, 2);
}
#[test]
fn m1_self_clap_public_save_preserves_rebuild_and_history() {
    let (project, media, instance) = m1_self_clap_fixture();
    assert!(m1_self_clap_source(0).iter().any(|sample| *sample != 0.0));
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let effect = &project.tracks()[0].chain()[0];
    assert_eq!(effect.id(), instance);
    assert!(effect.state_ref().is_none());
    assert_eq!(effect.params().len(), M1_SELF_CLAP_SEED.len());
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(effect.params().get(name), Some(&value));
    }
    let directory = tempfile::tempdir().unwrap();
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    assert!(service.compiler.project_dir().is_none());
    assert!(!service.transport().is_playing());
    assert!(!service.transport().is_recording());
    assert_eq!(service.live_clap_instances(), vec![instance]);
    let chain = {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        let chain = graph.inline_clap_identity_for_test(instance).unwrap();
        assert_ne!(chain.0, 0);
        assert_eq!(chain.1, 0);
        chain
    };
    let saved = service.save_project(directory.path(), "test").unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let effect = &service.project().tracks()[0].chain()[0];
    assert!(effect.params().is_empty());
    let state_ref = effect.state_ref().unwrap();
    assert_eq!(
        saved.saved_plugin_states(),
        &[(effect.plugin_id().clone(), state_ref.clone())]
    );
    let blob = float_persist::load_plugin_state(directory.path(), state_ref).unwrap();
    let state: serde_json::Value = serde_json::from_slice(&blob).unwrap();
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(state[name], value, "saved self-EQ parameter {name}");
    }
    let loaded = float_persist::load_project(directory.path())
        .into_loaded()
        .unwrap();
    let loaded_effect = &loaded.project().tracks()[0].chain()[0];
    assert_eq!(loaded_effect.state_ref(), Some(state_ref));
    assert!(loaded_effect.params().is_empty());

    let block = service.compiler.max_block_frames() / 2;
    assert_ne!(block, service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.inline_clap_identity_for_test(instance), Some(chain));
    }
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "rename after save",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: audio,
                    name: "Renamed audio".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    service.redo(&policy, true).unwrap();
    {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.inline_clap_identity_for_test(instance), Some(chain));
    }
    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    let expected = m1_self_clap_reference(M1_SELF_CLAP_START, M1_SELF_CLAP_END);
    m1_self_clap_callback_check(
        &rendered.samples,
        &expected,
        M1_SELF_CLAP_END - M1_SELF_CLAP_START,
    );
    service.shutdown().unwrap();
}

#[test]
fn m1_self_clap_public_save_as_preserves_rebuild() {
    let (project, media) = m1_self_clap_callback_fixture();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let effect = &project.tracks()[0].chain()[0];
    assert!(effect.state_ref().is_none());
    assert_eq!(effect.params().len(), M1_SELF_CLAP_SEED.len());
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(effect.params().get(name), Some(&value));
    }
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    assert!(!service.transport().is_playing());
    assert!(!service.transport().is_recording());
    let chain = {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        let chain = graph.inline_clap_identity_for_test(instance).unwrap();
        assert_ne!(chain.0, 0);
        assert_eq!(chain.1, 0);
        chain
    };
    let saved = service.save_project(first.path(), "test").unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let effect = &service.project().tracks()[0].chain()[0];
    assert!(effect.params().is_empty());
    let state_ref = effect.state_ref().unwrap().clone();
    assert_eq!(
        saved.saved_plugin_states(),
        &[(effect.plugin_id().clone(), state_ref.clone())]
    );
    let state: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(first.path(), &state_ref).unwrap(),
    )
    .unwrap();
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(state[name], value);
    }
    let saved_as = service.save_project(second.path(), "test").unwrap();
    assert!(!saved_as.plugin_state_capture_deferred);
    assert!(!saved_as.plugin_state_capture_incomplete);
    assert!(saved_as.plugin_state_capture_failed_instances.is_empty());
    let effect = &service.project().tracks()[0].chain()[0];
    assert_eq!(effect.state_ref(), Some(&state_ref));
    assert!(effect.params().is_empty());
    assert_eq!(
        saved_as.saved_plugin_states(),
        &[(effect.plugin_id().clone(), state_ref.clone())]
    );
    let state: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(second.path(), &state_ref).unwrap(),
    )
    .unwrap();
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(state[name], value);
    }
    let loaded = float_persist::load_project(second.path())
        .into_loaded()
        .unwrap();
    let effect = &loaded.project().tracks()[0].chain()[0];
    assert_eq!(effect.state_ref(), Some(&state_ref));
    assert!(effect.params().is_empty());
    drop(first);
    let block = service.compiler.max_block_frames() / 2;
    assert_ne!(block, service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.inline_clap_identity_for_test(instance), Some(chain));
    }
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "rename after save as",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: audio,
                    name: "Renamed audio".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    service.redo(&policy, true).unwrap();
    {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.inline_clap_identity_for_test(instance), Some(chain));
    }
    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    m1_self_clap_callback_check(
        &rendered.samples,
        &m1_self_clap_reference(M1_SELF_CLAP_START, M1_SELF_CLAP_END),
        M1_SELF_CLAP_END - M1_SELF_CLAP_START,
    );
    service.shutdown().unwrap();
}

#[test]
fn m1_self_clap_public_save_retained_callback_program() {
    let (project, media) = m1_self_clap_callback_fixture();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let effect = &project.tracks()[0].chain()[0];
    assert!(effect.state_ref().is_none());
    assert_eq!(effect.params().len(), M1_SELF_CLAP_SEED.len());
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(effect.params().get(name), Some(&value));
    }
    let directory = tempfile::tempdir().unwrap();
    let mut service =
        EngineService::new_with_semantic_self_clap_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let graph_a = service.runtime.published_graph_for_test();
    let chain = graph_a.inline_clap_identity_for_test(instance).unwrap();
    assert!(graph_a.self_clap_contract_for_test());
    assert_ne!(chain.0, 0);
    assert_eq!(chain.1, 0);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let reference = m1_self_clap_reference(0, 8192);
    m1_self_clap_callback_check(
        &m1_self_clap_callback_process(&mut rt, 1200),
        &reference[..2400],
        1200,
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    service.transport().stop();
    m1_self_clap_callback_process(&mut rt, 128);
    assert!(!service.transport().is_playing());
    assert!(!service.transport().is_recording());
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "publish metadata before save",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: audio,
                    name: "Renamed audio".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let graph_b = service.runtime.published_graph_for_test();
    assert!(!std::ptr::eq(&*graph_a, &*graph_b));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    assert_eq!(graph_b.inline_clap_identity_for_test(instance), Some(chain));
    let saved = service.save_project(directory.path(), "test").unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let effect = &service.project().tracks()[0].chain()[0];
    assert!(effect.params().is_empty());
    let state_ref = effect.state_ref().unwrap();
    assert_eq!(
        saved.saved_plugin_states(),
        &[(effect.plugin_id().clone(), state_ref.clone())]
    );
    let state: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(directory.path(), state_ref).unwrap(),
    )
    .unwrap();
    for (name, value) in M1_SELF_CLAP_SEED {
        assert_eq!(state[name], value);
    }
    let loaded = float_persist::load_project(directory.path())
        .into_loaded()
        .unwrap();
    let effect = &loaded.project().tracks()[0].chain()[0];
    assert_eq!(effect.state_ref(), Some(state_ref));
    assert!(effect.params().is_empty());
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    let block = service.compiler.max_block_frames() / 2;
    assert_ne!(block, service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    {
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.self_clap_contract_for_test());
        assert_eq!(graph.inline_clap_identity_for_test(instance), Some(chain));
        assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    }
    service.undo(&policy, true).unwrap();
    let graph_c = service.runtime.published_graph_for_test();
    assert!(graph_c.self_clap_contract_for_test());
    assert_eq!(graph_c.inline_clap_identity_for_test(instance), Some(chain));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    let rendered = service
        .render_current(M1_SELF_CLAP_START as u64, M1_SELF_CLAP_END as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    m1_self_clap_callback_check(
        &rendered.samples,
        &m1_self_clap_reference(M1_SELF_CLAP_START, M1_SELF_CLAP_END),
        M1_SELF_CLAP_END - M1_SELF_CLAP_START,
    );
    drop(graph_c);
    drop(graph_b);
    drop(graph_a);
    drop(rt);
    service.shutdown().unwrap();
}
