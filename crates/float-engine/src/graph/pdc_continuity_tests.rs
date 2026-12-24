//! Fixed-PDC history continuity at callback adoption in the semantic Bus fader profile.

use super::*;
use basedrop::Shared;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipFades, ClipId, Db, EffectInstance, MediaAsset,
    MediaStorageMode, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, SendRoute,
    Track, TrackMixState,
};

const FRAMES: usize = 4096;
const PREFIX: usize = 1200;
const LATENCY: usize = 96;
const A: u128 = 0xa1;
const U: u128 = 0xa2;
const BUS: u128 = 0xa3;
const MASTER: u128 = 0xa4;
const W: u128 = 0xa5;
const A_MEDIA: u128 = 0xb1;
const U_MEDIA: u128 = 0xb2;

fn uid(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn track_id(n: u128) -> TrackId {
    TrackId::from_uuid(uid(n))
}

#[derive(Clone, Copy)]
struct Variant {
    tempo: f64,
    limiter: bool,
    u_fade: bool,
    u_mute: bool,
    u_name: &'static str,
    bus_last: f64,
    extra_track: bool,
}

impl Default for Variant {
    fn default() -> Self {
        Self {
            tempo: 120.0,
            limiter: true,
            u_fade: false,
            u_mute: false,
            u_name: "U",
            bus_last: -1.0,
            extra_track: false,
        }
    }
}

fn plugin_lane(id: u128, instance: u128, slot: &str, points: [(usize, f64); 2]) -> AutomationLane {
    serde_json::from_value(serde_json::json!({
        "id": uid(id),
        "target": {"kind": "plugin", "instance_id": uid(instance), "stable_slot_id": slot,
            "plugin_id": {"backend": "built_in", "id": "float.comp"}, "param_id": "makeup_gain_db"},
        "timebase": "absolute_sample", "state": {"state": "active"},
        "points": points.map(|(at, value)| serde_json::json!({
            "at": {"type": "absolute", "start": at}, "value": value, "curve": {"curve": "hold"}
        }))
    }))
    .unwrap()
}

fn comp(id: u128, slot: &str) -> EffectInstance {
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(uid(id)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        slot,
        0,
    );
    effect.set_param("threshold_db".into(), 0.0);
    effect.set_param("ratio".into(), 1.0);
    effect
}

fn clip(id: u128, media: u128, fades: ClipFades) -> Clip {
    Clip::new(
        ClipId::from_uuid(uid(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(FRAMES as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                MediaId::from_uuid(uid(media)),
                SampleTime::ZERO,
                FRAMES as i64,
                StretchMode::None,
            )
            .unwrap(),
        ),
        fades,
        Db::UNITY,
    )
    .unwrap()
}

/// A feeds the Bus after a 96-frame limiter; U and W are aligned only by PDC.
fn project(variant: Variant) -> Project {
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uid(0xc1)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "limiter",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let mut a_chain = vec![comp(0xc2, "compressor")];
    if variant.limiter {
        a_chain.insert(0, limiter);
    }
    let u_fades = if variant.u_fade {
        ClipFades {
            fade_in: None,
            fade_out: Some(
                Fade::new(DurationValue::samples(64).unwrap(), FadeCurve::default()).unwrap(),
            ),
        }
    } else {
        ClipFades::default()
    };
    let bus_lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uid(0xd3), "target": {"kind": "track_fader", "track": uid(BUS)},
        "timebase": "absolute_sample", "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": -6.0, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 200}, "value": variant.bus_last, "curve": {"curve": "hold"}}
        ]
    }))
    .unwrap();
    let mut tracks = vec![
        Track::from_parts(
            track_id(A),
            TrackKind::Audio,
            "A",
            vec![clip(0xe1, A_MEDIA, ClipFades::default())],
            a_chain,
            vec![plugin_lane(
                0xd1,
                0xc2,
                "compressor",
                [(0, 0.1), (200, 6.0)],
            )],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(U),
            TrackKind::Audio,
            variant.u_name,
            vec![clip(0xe2, U_MEDIA, u_fades)],
            vec![comp(0xc3, "compressor-u")],
            vec![plugin_lane(
                0xd2,
                0xc3,
                "compressor-u",
                [(0, -1.0), (377, 3.0)],
            )],
            TrackMixState {
                mute: variant.u_mute,
                ..TrackMixState::default()
            },
        ),
        Track::from_parts(
            track_id(W),
            TrackKind::Audio,
            "W",
            vec![clip(0xe3, A_MEDIA, ClipFades::default())],
            vec![],
            vec![],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(BUS),
            TrackKind::Bus,
            "Bus",
            vec![],
            vec![],
            vec![bus_lane],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(MASTER),
            TrackKind::Master,
            "Master",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        ),
    ];
    if variant.extra_track {
        tracks.push(Track::from_parts(
            track_id(0xa6),
            TrackKind::Audio,
            "extra",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        ));
    }
    let send = |source, pre_fader| SendRoute {
        source: track_id(source),
        destination: track_id(BUS),
        gain: Db::UNITY,
        enabled: true,
        pre_fader,
        source_output: None,
        destination_input: None,
    };
    let asset = |id, path| {
        MediaAsset::new(
            MediaId::from_uuid(uid(id)),
            None,
            path,
            "pdc-continuity",
            MediaStorageMode::ProxyOnlyRecovered,
        )
    };
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uid(0xf0)),
            48_000,
            TempoMap::constant(48_000, variant.tempo).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(Some(track_id(MASTER)), vec![send(A, false), send(U, true)]),
        vec![
            asset(A_MEDIA, "media/proxy/a.wav"),
            asset(U_MEDIA, "media/proxy/u.wav"),
        ],
    )
    .unwrap()
}

fn source(seed: usize) -> Arc<[f32]> {
    (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * (13 + seed) % 67) as f32 - 33.0) * 0.004,
                ((n * (31 + seed) % 79) as f32 - 39.0) * 0.003,
            ]
        })
        .collect::<Vec<_>>()
        .into()
}

fn media_with(u: Arc<[f32]>) -> PlaybackMedia {
    PlaybackMedia::from([
        (
            MediaId::from_uuid(uid(A_MEDIA)),
            MediaBuffer::new(source(4), 2, 48_000).unwrap(),
        ),
        (
            MediaId::from_uuid(uid(U_MEDIA)),
            MediaBuffer::new(u, 2, 48_000).unwrap(),
        ),
    ])
}

fn render(rt: &mut crate::RtProcessor, frames: usize) -> Vec<f32> {
    let mut output = vec![0.0; frames * 2];
    let chunks = [1, 37, 128, 19, 63];
    let (mut at, mut index) = (0, 0);
    while at < frames {
        let count = chunks[index % chunks.len()].min(frames - at);
        rt.process(&mut output[at * 2..(at + count) * 2]);
        at += count;
        index += 1;
    }
    output
}

/// Runs one physical callback boundary without rendering frames.
fn adopt(rt: &mut crate::RtProcessor) {
    let mut empty: [f32; 0] = [];
    rt.process(&mut empty);
}

struct Live {
    runtime: crate::PlaybackRuntime,
    rt: crate::RtProcessor,
    compiler: GraphCompiler,
    project: Project,
    media: PlaybackMedia,
    generation: u64,
}

impl Live {
    fn start() -> Self {
        let compiler = GraphCompiler::new().with_semantic_bus_fader_profile();
        let project = project(Variant::default());
        let media = media_with(source(0));
        let graph = compiler.compile(&project, &media, 1).unwrap();
        assert!(graph.bus_fader_contract_for_test());
        let mut runtime = crate::PlaybackRuntime::new(graph, 16);
        assert!(runtime.transport().play());
        let mut rt = runtime.take_rt_processor().unwrap();
        render(&mut rt, PREFIX);
        let active = runtime.published_graph_for_test();
        assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*active));
        let history = active.main_output_history_for_test(track_id(U));
        assert_eq!(history.len(), LATENCY);
        assert!(history.iter().any(|&(left, _)| left != 0));
        Self {
            runtime,
            rt,
            compiler,
            project,
            media,
            generation: 1,
        }
    }

    fn active(&self) -> Shared<CompiledGraph> {
        let active = self.runtime.published_graph_for_test();
        assert!(std::ptr::eq(
            self.rt.active_graph_for_test().unwrap(),
            &*active
        ));
        active
    }

    /// Compiles against the published graph's pool, as a Service commit does.
    fn candidate(&mut self, project: &Project, media: &PlaybackMedia) -> CompiledGraph {
        self.generation += 1;
        let pool = self.runtime.builtin_processor_pool(&self.project);
        self.compiler
            .compile_reusing(project, media, self.generation, &pool)
            .unwrap()
    }

    fn publish(&mut self, variant: Variant, media: PlaybackMedia) -> Shared<CompiledGraph> {
        let project = project(variant);
        let graph = self.candidate(&project, &media);
        self.runtime.publish(graph);
        self.project = project;
        self.media = media;
        self.runtime.published_graph_for_test()
    }
}

#[test]
fn m1_bus_fader_pdc_continuity_copies_actual_active_history_past_skipped_candidate() {
    let mut live = Live::start();
    let a = live.active();
    let expected = a.main_output_history_for_test(track_id(U));
    let media = live.media.clone();
    let b = live.publish(
        Variant {
            u_name: "renamed",
            ..Variant::default()
        },
        media.clone(),
    );
    let c = live.publish(
        Variant {
            u_name: "renamed",
            bus_last: -8.0,
            ..Variant::default()
        },
        media,
    );
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*a));
    adopt(&mut live.rt);
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*c));
    assert!(matches!(
        live.rt.pdc_history_copy_for_test(),
        PdcHistoryCopy::Copied { delays } if delays >= 3
    ));
    // The automated U compressor stayed the same live instance, so U is copied
    // from A, the graph that actually rendered, and never from the skipped B.
    assert!(c.pdc_history_copied_for_test(track_id(U)));
    assert!(c.pdc_history_copied_for_test(track_id(W)));
    assert_eq!(c.main_output_history_for_test(track_id(U)), expected);
    assert_eq!(a.main_output_history_for_test(track_id(U)), expected);
    assert!(b.main_output_delay_pristine_for_test(track_id(U)));
    assert!(!b.pdc_history_copied_for_test(track_id(U)));
    // U's pre-fader send delay is fed by U alone. The Bus output delay holds samples
    // already scaled by the previous Bus fader and is never copied.
    assert!(c.pdc_send_history_copied_for_test(1));
    assert!(!c.pdc_history_copied_for_test(track_id(BUS)));
    assert!(!c.pdc_history_copied_for_test(track_id(MASTER)));
}

#[test]
fn m1_bus_fader_pdc_continuity_defers_busy_leases_without_partial_copy() {
    // Same lease: the existing shared-state deferral keeps the candidate untouched.
    let mut live = Live::start();
    let a = live.active();
    let expected = a.main_output_history_for_test(track_id(W));
    let media = live.media.clone();
    let c = live.publish(Variant::default(), media);
    assert!(a.shares_state_lease_with(&c));
    let lease = a.try_state_lease().unwrap();
    let mut output = vec![1.0; 64];
    live.rt.process(&mut output);
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*a));
    assert!(c.main_output_delay_pristine_for_test(track_id(U)));
    assert!(c.main_output_delay_pristine_for_test(track_id(W)));
    drop(lease);
    adopt(&mut live.rt);
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*c));
    assert!(c.pdc_history_copied_for_test(track_id(W)));
    assert_eq!(c.main_output_history_for_test(track_id(W)), expected);

    // Separate lease: only the adoption copy can see it, and it must defer.
    let mut live = Live::start();
    let a = live.active();
    let expected = a.main_output_history_for_test(track_id(W));
    live.generation += 1;
    let fresh = live
        .compiler
        .compile(&live.project, &live.media, live.generation)
        .unwrap();
    live.runtime.publish(fresh);
    let c = live.runtime.published_graph_for_test();
    assert!(!a.shares_state_lease_with(&c));
    let lease = c.try_state_lease().unwrap();
    for _ in 0..2 {
        let mut output = vec![1.0; 64];
        live.rt.process(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(live.rt.pdc_history_copy_for_test(), PdcHistoryCopy::Busy);
        assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*a));
        assert!(c.main_output_delay_pristine_for_test(track_id(W)));
        assert!(!c.pdc_history_copied_for_test(track_id(W)));
    }
    assert_eq!(
        live.runtime.activation_status().deferred_reason,
        Some(crate::ActivationDeferredReason::Busy)
    );
    assert_eq!(a.main_output_history_for_test(track_id(W)), expected);
    drop(lease);
    adopt(&mut live.rt);
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*c));
    assert_eq!(c.main_output_history_for_test(track_id(W)), expected);
    // A freshly built U compressor is not the instance that rendered A's history.
    assert!(!c.pdc_history_copied_for_test(track_id(U)));
    assert!(c.main_output_delay_pristine_for_test(track_id(U)));
}

#[test]
fn m1_bus_fader_pdc_continuity_rejects_mismatched_inputs() {
    // Different immutable U source storage with identical samples.
    let mut live = Live::start();
    let mut media = live.media.clone();
    media.insert(
        MediaId::from_uuid(uid(U_MEDIA)),
        MediaBuffer::new(source(0), 2, 48_000).unwrap(),
    );
    let c = live.publish(Variant::default(), media);
    adopt(&mut live.rt);
    assert!(!c.pdc_history_copied_for_test(track_id(U)));
    assert!(c.main_output_delay_pristine_for_test(track_id(U)));
    assert!(c.pdc_history_copied_for_test(track_id(W)));

    // A changed U clip fade.
    let mut live = Live::start();
    let media = live.media.clone();
    let c = live.publish(
        Variant {
            u_fade: true,
            ..Variant::default()
        },
        media,
    );
    adopt(&mut live.rt);
    assert!(!c.pdc_history_copied_for_test(track_id(U)));
    assert!(c.pdc_history_copied_for_test(track_id(W)));

    // A changed PDC plan: without the limiter no track needs a delay.
    let mut live = Live::start();
    let media = live.media.clone();
    let c = live.publish(
        Variant {
            limiter: false,
            ..Variant::default()
        },
        media,
    );
    adopt(&mut live.rt);
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*c));
    assert!(!c.pdc_history_copied_for_test(track_id(U)));
    assert!(!c.pdc_history_copied_for_test(track_id(W)));

    // A changed time map.
    let mut live = Live::start();
    let media = live.media.clone();
    let c = live.publish(
        Variant {
            tempo: 100.0,
            ..Variant::default()
        },
        media,
    );
    adopt(&mut live.rt);
    assert_eq!(
        live.rt.pdc_history_copy_for_test(),
        PdcHistoryCopy::NotApplicable
    );
    assert!(c.main_output_delay_pristine_for_test(track_id(U)));
    assert!(c.main_output_delay_pristine_for_test(track_id(W)));
}

#[test]
fn m1_bus_fader_pdc_continuity_requires_continuous_transport() {
    for stop in [false, true] {
        let mut live = Live::start();
        let media = live.media.clone();
        let c = live.publish(Variant::default(), media);
        let transport = live.runtime.transport();
        if stop {
            transport.stop();
        } else {
            assert!(transport.seek(PREFIX as u64));
        }
        adopt(&mut live.rt);
        assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*c));
        assert_eq!(
            live.rt.pdc_history_copy_for_test(),
            PdcHistoryCopy::NotAttempted
        );
        assert!(c.main_output_delay_pristine_for_test(track_id(U)));
        assert!(c.main_output_delay_pristine_for_test(track_id(W)));
    }
}

#[test]
fn m1_bus_fader_pdc_continuity_private_candidates_leave_live_state() {
    let mut live = Live::start();
    let mut twin = Live::start();
    let a = live.active();
    let history = a.main_output_history_for_test(track_id(U));
    let changed = project(Variant {
        bus_last: -8.0,
        ..Variant::default()
    });
    // A proposal never adopts mutable built-ins, even while rendered offline.
    let pool = live
        .runtime
        .builtin_processor_pool(&live.project)
        .without_builtins();
    let proposal = live
        .compiler
        .compile_reusing(&changed, &live.media, 90, &pool)
        .unwrap();
    let mut scratch = vec![0.0; 512];
    proposal.render_offline_block(0, &mut scratch);
    drop(proposal);
    // An offline compiler does not keep live automated instances either.
    let offline = live
        .compiler
        .clone()
        .with_offline_rendering()
        .compile_reusing(
            &changed,
            &live.media,
            91,
            &live
                .runtime
                .builtin_processor_pool(&live.project)
                .without_builtins(),
        )
        .unwrap();
    offline.render_offline_block(0, &mut scratch);
    drop(offline);
    // A commit candidate keeps the live U compressor but writes nothing to it, so
    // dropping it unpublished leaves the old DSP and its parameters unchanged.
    let media = live.media.clone();
    let rejected = live.candidate(&changed, &media);
    drop(rejected);
    assert_eq!(a.main_output_history_for_test(track_id(U)), history);
    assert!(std::ptr::eq(live.rt.active_graph_for_test().unwrap(), &*a));
    let actual = render(&mut live.rt, 1024);
    let expected = render(&mut twin.rt, 1024);
    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(actual.to_bits(), expected.to_bits(), "sample {index}");
    }
}

#[test]
fn m1_bus_fader_pdc_continuity_copies_causal_history_after_mutation() {
    let mut live = Live::start();
    let a = live.active();
    let muted = project(Variant {
        u_mute: true,
        ..Variant::default()
    });
    // Rejected shape and NoOp updates change nothing.
    assert!(!live.runtime.update_mix_parameters(&project(Variant {
        extra_track: true,
        ..Variant::default()
    })));
    assert!(live.runtime.update_mix_parameters(&live.project));
    // A mute without a ramp enters U's delay, then is reverted inside the window.
    assert!(live.runtime.update_mix_parameters(&muted));
    render(&mut live.rt, 40);
    assert!(live.runtime.update_mix_parameters(&live.project));
    render(&mut live.rt, 20);
    let history = a.main_output_history_for_test(track_id(U));
    assert!(
        history[LATENCY - 60..LATENCY - 20]
            .iter()
            .all(|&(left, right)| left == 0 && right == 0)
    );
    assert!(history[..LATENCY - 60].iter().any(|&(left, _)| left != 0));
    let media = live.media.clone();
    let c = live.publish(Variant::default(), media);
    adopt(&mut live.rt);
    // The copy is what A rendered, including the reverted mute; it is not a
    // reconstruction of what C would have rendered from the current program.
    assert!(c.pdc_history_copied_for_test(track_id(U)));
    assert_eq!(c.main_output_history_for_test(track_id(U)), history);

    // A candidate mutated before adoption no longer renders U like A.
    let mut live = Live::start();
    let media = live.media.clone();
    let c = live.publish(Variant::default(), media);
    assert!(live.runtime.update_mix_parameters(&muted));
    adopt(&mut live.rt);
    assert!(!c.pdc_history_copied_for_test(track_id(U)));
    assert!(c.pdc_history_copied_for_test(track_id(W)));
}

// The extra disabled route changes compiled send indices without changing audio.
fn send_shift_project(include_disabled: bool) -> Project {
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uid(0x1c1)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "send-shift-limiter",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uid(0x1d1), "target": {"kind": "track_fader", "track": uid(BUS)},
        "timebase": "absolute_sample", "state": {"state": "active"},
        "points": [{"at": {"type": "absolute", "start": 0}, "value": -1.0,
                    "curve": {"curve": "hold"}}]
    }))
    .unwrap();
    let tracks = vec![
        Track::from_parts(
            track_id(A),
            TrackKind::Audio,
            "raw",
            vec![clip(0x1e1, A_MEDIA, ClipFades::default())],
            vec![],
            vec![],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(U),
            TrackKind::Audio,
            "limited",
            vec![clip(0x1e2, U_MEDIA, ClipFades::default())],
            vec![limiter],
            vec![],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(BUS),
            TrackKind::Bus,
            "B",
            vec![],
            vec![],
            vec![lane],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(W),
            TrackKind::Bus,
            "C",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        ),
        Track::from_parts(
            track_id(MASTER),
            TrackKind::Master,
            "Master",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        ),
    ];
    let route = |source, destination, enabled| SendRoute {
        source: track_id(source),
        destination: track_id(destination),
        gain: Db::UNITY,
        enabled,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };
    let mut sends = Vec::new();
    if include_disabled {
        sends.push(route(A, W, false));
    }
    sends.extend([route(A, BUS, true), route(U, BUS, true)]);
    let asset = |id, path| {
        MediaAsset::new(
            MediaId::from_uuid(uid(id)),
            None,
            path,
            "send-shift",
            MediaStorageMode::ProxyOnlyRecovered,
        )
    };
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uid(0x1f0)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(Some(track_id(MASTER)), sends),
        vec![
            asset(A_MEDIA, "media/proxy/a.wav"),
            asset(U_MEDIA, "media/proxy/u.wav"),
        ],
    )
    .unwrap()
}

fn send_shift_index(graph: &CompiledGraph, source: TrackId, destination: TrackId) -> usize {
    graph
        .sends
        .iter()
        .position(|send| {
            send.enabled
                && graph.tracks[send.source].id == source
                && graph.tracks[send.destination].id == destination
        })
        .unwrap()
}

fn send_shift_reference(a: &[f32], limited: &[f32], frame: usize, channel: usize) -> f32 {
    let index = (frame - LATENCY) * 2 + channel;
    let sum = a[index] + limited[index];
    sum + sum * 10.0_f32.powf(-1.0 / 20.0)
}

#[test]
fn m1_bus_fader_pdc_send_history_survives_unrelated_route_removal() {
    const TRANSITION: usize = 720;
    const TAIL: usize = 512;
    let old_project = send_shift_project(true);
    let new_project = send_shift_project(false);
    assert_eq!(old_project.meta(), new_project.meta());
    assert_eq!(old_project.tracks(), new_project.tracks());
    assert_eq!(
        &old_project.mixer().sends()[1..],
        new_project.mixer().sends()
    );
    assert!(!old_project.mixer().sends()[0].enabled);
    assert_eq!(old_project.mixer().sends()[0].destination, track_id(W));
    let raw = source(4);
    let limited = source(0);
    let media = media_with(limited.clone());
    let compiler = GraphCompiler::new().with_semantic_bus_fader_profile();
    let old_graph = compiler.compile(&old_project, &media, 1).unwrap();
    assert!(old_graph.bus_fader_contract_for_test());
    assert_eq!(
        old_graph.render_audit().endpoint_lag_frames,
        Some(LATENCY as u64)
    );
    let old_index = send_shift_index(&old_graph, track_id(A), track_id(BUS));
    assert_eq!(old_index, 1);
    assert_eq!(old_graph.sends[old_index].delay.delay(), LATENCY as u32);
    let bus_index = old_graph
        .tracks
        .iter()
        .position(|t| t.id == track_id(BUS))
        .unwrap();
    assert_eq!(old_graph.tracks[bus_index].main_output_delay.delay(), 0);
    let mut runtime = crate::PlaybackRuntime::new(old_graph, 16);
    assert!(runtime.transport().play());
    let mut rt = runtime.take_rt_processor().unwrap();
    let prefix = render(&mut rt, PREFIX);
    assert_eq!(prefix.len(), PREFIX * 2);
    for frame in LATENCY + 32..PREFIX {
        for channel in 0..2 {
            let expected = send_shift_reference(&raw, &limited, frame, channel);
            assert!(
                (prefix[frame * 2 + channel] - expected).abs() <= 1.0e-6,
                "prefix frame {frame} channel {channel}"
            );
        }
    }
    let old = runtime.published_graph_for_test();
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*old));
    let old_history = old.sends[old_index].delay.pending_history_bits_for_test();
    assert_eq!(old_history.len(), LATENCY);
    for (offset, &(left, right)) in old_history.iter().enumerate() {
        let source_index = (PREFIX - LATENCY + offset) * 2;
        assert!((f32::from_bits(left) - raw[source_index]).abs() <= 1.0e-6);
        assert!((f32::from_bits(right) - raw[source_index + 1]).abs() <= 1.0e-6);
    }
    let pool = runtime.builtin_processor_pool(&old_project);
    let new_graph = compiler
        .compile_reusing(&new_project, &media, 2, &pool)
        .unwrap();
    assert!(new_graph.bus_fader_contract_for_test());
    assert_eq!(
        new_graph.render_audit().endpoint_lag_frames,
        Some(LATENCY as u64)
    );
    let new_index = send_shift_index(&new_graph, track_id(A), track_id(BUS));
    assert_eq!(new_index, 0);
    assert_eq!(send_shift_index(&old, track_id(U), track_id(BUS)), 2);
    assert_eq!(send_shift_index(&new_graph, track_id(U), track_id(BUS)), 1);
    assert_eq!(new_graph.sends[new_index].delay.delay(), LATENCY as u32);
    assert_eq!(new_graph.tracks[bus_index].main_output_delay.delay(), 0);
    assert!(new_graph.sends[new_index].delay.is_pristine_for_test());
    runtime.publish(new_graph);
    let new = runtime.published_graph_for_test();
    adopt(&mut rt);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*new));
    let copied_history = new.sends[new_index].delay.pending_history_bits_for_test();
    let actual = render(&mut rt, TRANSITION + TAIL);
    assert_eq!(actual.len(), (TRANSITION + TAIL) * 2);
    let previous = [0, 1].map(|channel| send_shift_reference(&raw, &limited, PREFIX - 1, channel));
    for (index, &sample) in actual.iter().enumerate() {
        let frame = index / 2;
        let channel = index % 2;
        let current = send_shift_reference(&raw, &limited, PREFIX + frame, channel);
        let expected = if frame < TRANSITION {
            previous[channel] + (current - previous[channel]) * frame as f32 / TRANSITION as f32
        } else {
            current
        };
        assert!(
            (sample - expected).abs() <= 1.0e-6,
            "frame {frame} channel {channel}: {sample} != {expected}"
        );
    }
    assert_eq!(copied_history.len(), old_history.len());
    assert_eq!(copied_history, old_history);
}

/// The media is silent from here on, so any output after a seek past it is stale.
const SPLIT: usize = 2048;

/// Plays `PREFIX` audible frames of `project` with that media.
fn playing_before_split() -> (crate::PlaybackRuntime, crate::RtProcessor) {
    let samples: Arc<[f32]> = (0..FRAMES * 2)
        .map(|i| if i / 2 < SPLIT { 0.25 } else { 0.0 })
        .collect();
    let media = PlaybackMedia::from([A_MEDIA, U_MEDIA].map(|id| {
        (
            MediaId::from_uuid(uid(id)),
            MediaBuffer::new(samples.clone(), 2, 48_000).unwrap(),
        )
    }));
    let graph = GraphCompiler::new()
        .with_semantic_bus_fader_profile()
        .compile(&project(Variant::default()), &media, 1)
        .unwrap();
    let mut runtime = crate::PlaybackRuntime::new(graph, 16);
    assert!(runtime.transport().play());
    let mut rt = runtime.take_rt_processor().unwrap();
    let before = render(&mut rt, PREFIX);
    assert!(before[PREFIX * 2 - 1] > 0.1);
    (runtime, rt)
}

fn assert_no_stale_audio(name: &str, rt: &mut crate::RtProcessor) {
    let after = render(rt, LATENCY * 2);
    let stale = after.iter().filter(|x| x.abs() > 1.0e-6).count();
    let peak = after.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
    assert_eq!(stale, 0, "{name}: stale samples, peak {peak}");
}

/// A seek must drop the old position everywhere it waits: the compensation lines
/// of `U` and `W`, and the limiter's own lookahead on `A`.
#[test]
fn seek_drops_old_audio_from_compensation_and_lookahead() {
    let (runtime, mut rt) = playing_before_split();
    assert!(runtime.transport().seek(SPLIT as u64 + 512));
    assert_no_stale_audio("seek", &mut rt);
}

/// A late worker owns the state across the seek and still writes old audio.
/// Nothing may be cleared under it, and what it wrote must not be heard later.
#[test]
fn seek_waits_for_a_late_worker_before_dropping_old_audio() {
    let (runtime, mut rt) = playing_before_split();
    let graph = runtime.published_graph_for_test();
    let lease = graph.try_state_lease().unwrap();
    let history = graph.main_output_history_for_test(track_id(U));
    assert!(runtime.transport().seek(SPLIT as u64 + 512));
    let mut output = vec![1.0; 64];
    rt.process(&mut output);
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert_eq!(graph.main_output_history_for_test(track_id(U)), history);
    // The worker may finish at any moment, so this callback must not even try to
    // render: a refused attempt would have been counted here.
    assert_eq!(graph.lease_fallback_blocks.load(Ordering::Relaxed), 0);
    let late = graph.tracks.iter().find(|t| t.id == track_id(U)).unwrap();
    for _ in 0..LATENCY {
        late.main_output_delay.process(0.25, 0.25);
    }
    drop(lease);
    assert_no_stale_audio("late worker", &mut rt);
}

/// Stopping drains only as many frames as the callbacks that ran while stopped.
#[test]
fn seek_while_stopped_drops_old_audio_on_play() {
    for (before_seek, after_seek) in [(16, 0), (0, 16), (16, 16)] {
        let (runtime, mut rt) = playing_before_split();
        let transport = runtime.transport();
        transport.stop();
        render(&mut rt, before_seek);
        assert!(transport.seek(SPLIT as u64 + 512));
        render(&mut rt, after_seek);
        assert!(transport.play());
        assert_no_stale_audio(&format!("stopped {before_seek}+{after_seek}"), &mut rt);
    }
}
