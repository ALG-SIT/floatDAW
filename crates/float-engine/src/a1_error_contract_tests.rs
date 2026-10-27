//! A1 D1/D2 use real compiled graphs and real selfCLAP process calls.
//! Enable `test-clap-lifecycle` explicitly; the default adapter has no seam.
use super::*;
use float_core::{
    AudioClipContent, Clip, ClipFades, ClipId, Db, EffectInstance, MediaAsset, MediaStorageMode,
    MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, SendRoute, TimeSignature,
    Track, TrackMixState,
};

pub(crate) const FRAMES: usize = 128;
pub(crate) fn iid(value: u128) -> InstanceId {
    InstanceId::from_uuid(uuid::Uuid::from_u128(value))
}
fn tid(value: u128) -> TrackId {
    TrackId::from_uuid(uuid::Uuid::from_u128(value))
}

// The service callback arms this on its own worker thread. One start consumes
// it after *all* members have started. No environment/global cross-test fault.
thread_local! {
    static START_FAULT: std::cell::Cell<Option<InstanceId>> = const { std::cell::Cell::new(None) };
}
pub(crate) fn arm_start_fault(instance: InstanceId) {
    START_FAULT.with(|fault| assert!(fault.replace(Some(instance)).is_none()));
}
pub(super) fn apply_start_fault(graph: &CompiledGraph) {
    if let Some(instance) = START_FAULT.with(|fault| fault.take()) {
        assert!(graph.test_set_hosted_member_started(instance, false));
    }
}

fn effect(instance: InstanceId, name: &str, slot: u32) -> EffectInstance {
    EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Clap,
            id: name.into(),
        },
        name,
        slot,
    )
}
fn pair() -> Vec<EffectInstance> {
    vec![
        effect(iid(0xa1_101), "dev.floatdaw.self-eq", 0),
        effect(iid(0xa1_102), "dev.floatdaw.self-comp", 0),
    ]
}
fn clip(media: MediaId, id: u128) -> Clip {
    Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(1024).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, 1024, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}
fn track(id: TrackId, kind: TrackKind, clips: Vec<Clip>, chain: Vec<EffectInstance>) -> Track {
    Track::from_parts(
        id,
        kind,
        "A1 fixture",
        clips,
        chain,
        Vec::new(),
        TrackMixState::default(),
    )
}
fn send(source: TrackId, destination: TrackId) -> SendRoute {
    SendRoute {
        source,
        destination,
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    }
}
fn project(tracks: Vec<Track>, sends: Vec<SendRoute>) -> (Project, PlaybackMedia) {
    assert!(
        self_clap_binary_path().is_some(),
        "FLOAT_SELF_CLAP_PATH must name same-WT selfCLAP"
    );
    let media = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let master = tracks
        .iter()
        .find(|t| t.kind() == TrackKind::Master)
        .map(Track::id);
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa1_110)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(master, sends),
        vec![MediaAsset::new(
            media,
            None,
            "media/a1.wav",
            "a1-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let samples = (0..1024)
        .map(|n| 0.1 + (n % 31) as f32 * 0.001)
        .collect::<Vec<_>>();
    (
        project,
        PlaybackMedia::from([(
            media,
            MediaBuffer::new(Arc::<[f32]>::from(samples), 1, 48_000).unwrap(),
        )]),
    )
}
pub(crate) fn d1_fixture(kind: TrackKind) -> (Project, PlaybackMedia) {
    let media = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let source = tid(0xa1_111);
    if kind == TrackKind::Audio {
        project(
            vec![track(source, kind, vec![clip(media, 0xa1_112)], pair())],
            vec![],
        )
    } else {
        let destination = tid(0xa1_113);
        project(
            vec![
                track(
                    source,
                    TrackKind::Audio,
                    vec![clip(media, 0xa1_112)],
                    vec![],
                ),
                track(destination, kind, vec![], pair()),
            ],
            if kind == TrackKind::Bus {
                vec![send(source, destination)]
            } else {
                vec![]
            },
        )
    }
}
fn compile(project: &Project, media: &PlaybackMedia) -> CompiledGraph {
    let graph = GraphCompiler::new().compile(project, media, 1).unwrap();
    assert!(
        graph.warnings().is_empty(),
        "fixture degraded: {:?}",
        graph.warnings()
    );
    graph
}
fn finite_nonzero(output: &[f32]) {
    assert!(output.iter().all(|s| s.is_finite()));
    assert!(
        output.iter().any(|s| s.abs() > 1.0e-6),
        "healthy control must be audible"
    );
}
fn exact_member(kind: TrackKind, failed: InstanceId) {
    let (project, media) = d1_fixture(kind);
    let graph = compile(&project, &media);
    // Prove an actual EQ/comp pair in the hosted chain, in this exact order.
    let hosted = graph
        .tracks
        .iter()
        .find(|t| t.hosted_chain.is_some())
        .unwrap();
    assert_eq!(
        hosted
            .processors
            .iter()
            .map(|p| p.instance_id)
            .collect::<Vec<_>>(),
        vec![iid(0xa1_101), iid(0xa1_102)]
    );
    graph.start_processing();
    let mut output = [0.0; FRAMES * 2];
    graph.render_offline_block_checked(0, &mut output).unwrap();
    finite_nonzero(&output);
    assert!(graph.test_set_hosted_member_started(failed, false));
    output.fill(0.75);
    let result = graph.render_offline_block_checked(FRAMES as u64, &mut output);
    let cleared = output.iter().all(|s| *s == 0.0);
    assert!(graph.test_set_hosted_member_started(failed, true));
    let followup = graph.render_offline_block_checked(256, &mut output);
    graph.stop_processing();
    assert!(cleared, "failed block must clear sentinel audio");
    followup.unwrap();
    finite_nonzero(&output);
    assert_eq!(
        result,
        Err(GraphRenderFailure::Processor(failed)),
        "D1 must identify the exact stopped member"
    );
}

macro_rules! member_test {
    ($name:ident, $kind:ident, $id:expr) => {
        #[test]
        #[ignore = "requires same-WT selfCLAP"]
        fn $name() {
            exact_member(TrackKind::$kind, iid($id));
        }
    };
}
member_test!(d1_audio_second_member, Audio, 0xa1_102);
member_test!(d1_bus_second_member, Bus, 0xa1_102);
member_test!(d1_master_second_member, Master, 0xa1_102);
member_test!(d1_audio_first_member_control, Audio, 0xa1_101);
member_test!(d1_bus_first_member_control, Bus, 0xa1_101);
member_test!(d1_master_first_member_control, Master, 0xa1_101);

// B owns the failing real hosted pair. A owns healthy nonzero audio. A selected
// bus receives only A unless the explicit B->A route is enabled.
fn stem_fixture(
    kind: TrackKind,
    route: Option<SendRoute>,
    mute: bool,
    solo: bool,
    master_mute: bool,
) -> (Project, PlaybackMedia, TrackId, TrackId) {
    let media = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let a = tid(0xa1_120);
    let b = tid(0xa1_121);
    let selected = tid(0xa1_122);
    let mut healthy = track(a, TrackKind::Audio, vec![clip(media, 0xa1_123)], vec![]);
    healthy.set_solo(solo);
    let mut failing = track(
        b,
        kind,
        if kind == TrackKind::Audio {
            vec![clip(media, 0xa1_124)]
        } else {
            vec![]
        },
        pair(),
    );
    failing.set_mute(mute);
    let mut master = track(tid(0xa1_125), TrackKind::Master, vec![], vec![]);
    master.set_mute(master_mute);
    let mut sends = vec![send(a, selected)];
    if let Some(route) = route {
        sends.push(route);
    }
    let (p, m) = project(
        vec![
            healthy,
            failing,
            track(selected, TrackKind::Bus, vec![], vec![]),
            master,
        ],
        sends,
    );
    (p, m, selected, b)
}
struct StemCase {
    kind: TrackKind,
    enabled: Option<bool>,
    pre_fader: bool,
    mute: bool,
    solo: bool,
    master_mute: bool,
    relevant: bool,
}
fn stem_case(config: StemCase) {
    let StemCase {
        kind,
        enabled,
        pre_fader,
        mute,
        solo,
        master_mute,
        relevant,
    } = config;
    let route = enabled.map(|enabled| {
        let mut r = send(tid(0xa1_121), tid(0xa1_122));
        r.enabled = enabled;
        r.pre_fader = pre_fader;
        r
    });
    let (project, media, selected, b) = stem_fixture(kind, route, mute, solo, master_mute);
    let graph = compile(&project, &media);
    let reference = compile(&project, &media); // independent processors, never pooled
    let target = graph.output_index_for_track(selected).unwrap();
    let reference_target = reference.output_index_for_track(selected).unwrap();
    let b_index = graph.tracks.iter().position(|t| t.id == b).unwrap();
    assert_eq!(
        track_reaches_output_target(&project, project.track(b).unwrap(), Some(selected)),
        relevant
    );
    assert_eq!(
        graph.track_reaches_master_target(b_index, Some(target), graph.tracks.len()),
        relevant
    );
    graph.start_processing();
    reference.start_processing();
    let mut actual = [0.0; FRAMES * 2];
    let mut expected = actual;
    graph
        .render_offline_block_checked_with_target(0, &mut actual, Some(target))
        .unwrap();
    reference
        .render_offline_block_checked_with_target(0, &mut expected, Some(reference_target))
        .unwrap();
    assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
    if !master_mute {
        finite_nonzero(&actual);
    }
    assert!(graph.test_set_hosted_member_started(iid(0xa1_101), false));
    actual.fill(0.75);
    let result = graph.render_offline_block_checked_with_target(128, &mut actual, Some(target));
    reference
        .render_offline_block_checked_with_target(128, &mut expected, Some(reference_target))
        .unwrap();
    graph.stop_processing();
    reference.stop_processing();
    assert_eq!(
        result,
        if relevant {
            Err(GraphRenderFailure::Processor(iid(0xa1_101)))
        } else {
            Ok(())
        },
        "D2 failure relevance: {kind:?}, enabled={enabled:?}, pre={pre_fader}, mute={mute}, solo={solo}, master_mute={master_mute}"
    );
    if relevant {
        assert!(actual.iter().all(|s| *s == 0.0));
    } else {
        assert_eq!(
            actual.map(f32::to_bits),
            expected.map(f32::to_bits),
            "unrelated failure must preserve independently rendered selected stem bits"
        );
    }
}
macro_rules! stem_test {
    ($name:ident, $kind:ident, $enabled:expr, $pre:expr, $mute:expr, $solo:expr, $master:expr, $relevant:expr) => {
        #[test]
        #[ignore = "requires same-WT selfCLAP"]
        fn $name() {
            stem_case(StemCase {
                kind: TrackKind::$kind,
                enabled: $enabled,
                pre_fader: $pre,
                mute: $mute,
                solo: $solo,
                master_mute: $master,
                relevant: $relevant,
            });
        }
    };
}
stem_test!(
    d2_audio_unrelated_selected_stem,
    Audio,
    None,
    false,
    false,
    false,
    false,
    false
);
stem_test!(
    d2_midi_unrelated_selected_stem,
    Midi,
    None,
    false,
    false,
    false,
    false,
    false
);
stem_test!(
    d2_bus_unrelated_selected_stem,
    Bus,
    None,
    false,
    false,
    false,
    false,
    false
);
stem_test!(
    d2_enabled_send_relevant,
    Audio,
    Some(true),
    false,
    false,
    false,
    false,
    true
);
stem_test!(
    d2_disabled_send_ignored,
    Audio,
    Some(false),
    false,
    false,
    false,
    false,
    false
);
stem_test!(
    d2_ordinary_mute_ignored,
    Audio,
    Some(true),
    false,
    true,
    false,
    false,
    false
);
stem_test!(
    d2_ordinary_solo_ignored,
    Audio,
    Some(true),
    false,
    false,
    true,
    false,
    false
);
stem_test!(
    d2_legacy_prefader_mute_relevant,
    Audio,
    Some(true),
    true,
    true,
    false,
    false,
    true
);
stem_test!(
    d2_legacy_prefader_solo_relevant,
    Midi,
    Some(true),
    true,
    false,
    true,
    false,
    true
);
stem_test!(
    d2_master_mute_policy,
    Audio,
    Some(true),
    true,
    true,
    false,
    true,
    false
);

// Port endpoints are backed by the real multibus sandbox fixture, because
// selfCLAP has no auxiliary bus. Never invent a CLAP bus in compiled state.
pub(crate) fn port_fixture(
    stage_tap: bool,
    enabled: bool,
    mute: bool,
) -> (Project, PlaybackMedia, TrackId, TrackId, InstanceId) {
    let media = MediaId::from_uuid(uuid::Uuid::from_u128(0xa1_100));
    let a = tid(0xa1_130);
    let b = tid(0xa1_131);
    let selected = tid(0xa1_132);
    let sandbox_id = iid(0xa1_133);
    let multibus = EffectInstance::new(
        sandbox_id,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".into(),
        },
        "multibus",
        0,
    );
    let mut source = track(
        b,
        TrackKind::Audio,
        vec![clip(media, 0xa1_134)],
        if stage_tap {
            vec![multibus.clone()]
        } else {
            pair()
        },
    );
    source.set_mute(mute);
    let healthy = track(
        a,
        TrackKind::Audio,
        vec![clip(media, 0xa1_135)],
        if stage_tap { vec![] } else { vec![multibus] },
    );
    let mut route = send(b, if stage_tap { selected } else { a });
    route.enabled = enabled;
    if stage_tap {
        route.source_output = Some(float_core::PluginBusPort {
            instance: sandbox_id,
            bus: 1,
        });
    } else {
        route.destination_input = Some(float_core::PluginBusPort {
            instance: sandbox_id,
            bus: 1,
        });
    }
    let (p, m) = project(
        vec![
            healthy,
            source,
            track(selected, TrackKind::Bus, vec![], vec![]),
        ],
        vec![send(a, selected), route],
    );
    // Persisted legacy SENDs must survive deserialize before graph lowering.
    let bytes =
        float_persist::serialize_project_json(&p, float_core::ProjectRevision::ZERO, "a1-fixture")
            .unwrap();
    let p = float_persist::deserialize_project_json(&bytes)
        .unwrap()
        .into_project();
    (
        p,
        m,
        selected,
        b,
        if stage_tap { sandbox_id } else { iid(0xa1_101) },
    )
}

fn selected_master_case(muted: bool) {
    let (original, media) = d1_fixture(TrackKind::Master);
    let mut tracks = original.tracks().to_vec();
    tracks
        .iter_mut()
        .find(|t| t.kind() == TrackKind::Master)
        .unwrap()
        .set_mute(muted);
    let project = Project::new(
        original.meta().clone(),
        tracks,
        original.mixer().clone(),
        original.pool().to_vec(),
    )
    .unwrap();
    let graph = compile(&project, &media);
    let target = graph
        .output_index_for_track(project.tracks()[0].id())
        .unwrap();
    graph.start_processing();
    let mut output = [0.0; FRAMES * 2];
    graph
        .render_offline_block_checked_with_target(0, &mut output, Some(target))
        .unwrap();
    if !muted {
        finite_nonzero(&output);
    }
    assert!(graph.test_set_hosted_member_started(iid(0xa1_101), false));
    output.fill(0.75);
    let result = graph.render_offline_block_checked_with_target(128, &mut output, Some(target));
    graph.stop_processing();
    assert!(output.iter().all(|s| *s == 0.0));
    assert_eq!(
        result,
        if muted {
            Ok(())
        } else {
            Err(GraphRenderFailure::Processor(iid(0xa1_101)))
        },
        "selected stem retains Master mute policy"
    );
}
#[test]
#[ignore = "requires same-WT selfCLAP"]
fn d2_selected_stem_master_failure_relevant() {
    selected_master_case(false);
}
#[test]
#[ignore = "requires same-WT selfCLAP"]
fn d2_selected_stem_muted_master_failure_ignored() {
    selected_master_case(true);
}

#[test]
#[ignore = "requires same-WT selfCLAP"]
fn a1_busy_chain_has_no_guilty_member_invalidates_mix_and_recovers() {
    use crate::service::EngineServiceError;
    use float_clap_host_adapter::RetainedChainFailureCause;
    for kind in [TrackKind::Audio, TrackKind::Bus, TrackKind::Master] {
        let (project, media) = d1_fixture(kind);
        let graph = compile(&project, &media);
        let hosted = graph
            .tracks
            .iter()
            .find(|t| t.hosted_chain.is_some())
            .unwrap();
        let chain = hosted.hosted_chain.as_ref().unwrap();
        graph.start_processing();
        let mut output = [0.0; FRAMES * 2];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        finite_nonzero(&output);
        chain.test_set_chain_busy(true);
        output.fill(0.75);
        let result = graph.render_offline_block_checked(FRAMES as u64, &mut output);
        chain.test_set_chain_busy(false);
        let expected = RetainedChainFailure {
            processor_index: None,
            cause: RetainedChainFailureCause::Busy,
        };
        assert_eq!(
            result,
            Err(GraphRenderFailure::HostedChain {
                track: hosted.id,
                failure: expected
            })
        );
        assert!(output.iter().all(|s| *s == 0.0));
        assert!(matches!(EngineServiceError::from(result.unwrap_err()),
            EngineServiceError::OfflineHostedChainFailed { track, failure } if track == hosted.id && failure == expected));
        graph
            .render_offline_block_checked(256, &mut output)
            .unwrap();
        finite_nonzero(&output);
        graph.stop_processing();
    }
}
