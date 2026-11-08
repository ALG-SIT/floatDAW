use super::ordinary_editing_tests::{context, policy};
use super::*;

fn snapshot(project: &Project) -> Vec<u8> {
    float_persist::serialize_project_json(
        project,
        float_core::ProjectRevision::ZERO,
        "ordinary-test",
    )
    .unwrap()
}

fn different(a: &[f32], b: &[f32]) -> bool {
    a.iter().zip(b).any(|(a, b)| (a - b).abs() > 1e-6)
}

fn callback(service: &EngineService, rt: &mut crate::RtProcessor) -> Vec<f32> {
    assert!(service.transport().seek(0));
    service.transport().play();
    let mut samples = vec![0.0; 2048];
    // Stateful EQ tails survive seek by design. Repeat the same content until
    // its filter history settles; compare PCM, not an assumption of DSP reset.
    for _ in 0..8 {
        assert!(service.transport().seek(0));
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut samples));
        assert_eq!(
            assert_no_alloc::violation_count(),
            0,
            "callback allocated or freed"
        );
    }
    samples
}

fn gesture(kind: u8) {
    let (project, media) = music_flow_project(true, false, false, true, false);
    let mut tracks = project.tracks().to_vec();
    if kind == 2 {
        let t = &tracks[0];
        let mut comp = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "Compressor",
            0,
        );
        comp.set_param("threshold_db".into(), 0.0);
        comp.set_param("makeup_gain_db".into(), 0.0);
        tracks[0] = Track::from_parts(
            t.id(),
            t.kind(),
            t.name(),
            t.clips().to_vec(),
            vec![comp],
            vec![],
            TrackMixState::default(),
        );
    }
    let project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap();
    let _dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        _dir.path(),
        vec![],
    )
    .unwrap();
    let track = service.project().tracks()[0].id();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04));
    let mut rt = service.take_rt_processor().unwrap();
    let baseline = callback(&service, &mut rt);
    let before_project = snapshot(service.project());
    let revision = service.bus.revision();
    let graph = service.runtime.published_graph_for_test();
    let metadata = graph.semantic_bytes_for_test();
    let latency = graph.render_audit().endpoint_lag_frames;
    let preview = |service: &EngineService, cancel: bool| match kind {
        0 => service.preview_track_param(
            track,
            &TrackParam::Volume(Db::new(if cancel { 0.0 } else { -12.0 }).unwrap()),
        ),
        1 => service.preview_track_param(
            track,
            &TrackParam::Pan(float_core::Pan::new(if cancel { 0.0 } else { 1.0 }).unwrap()),
        ),
        _ => service.preview_effect_parameter(
            instance,
            "makeup_gain_db",
            if cancel { 0.0 } else { -12.0 },
        ),
    };
    assert!(preview(&service, false));
    let audition = callback(&service, &mut rt);
    assert!(
        different(&baseline, &audition),
        "preview must change actual callback PCM"
    );
    assert_eq!(service.bus.revision(), revision);
    assert!(service.bus.history().is_empty());
    assert_eq!(snapshot(service.project()), before_project);
    assert_eq!(graph.semantic_bytes_for_test(), metadata);
    assert_eq!(graph.render_audit().endpoint_lag_frames, latency);
    assert!(preview(&service, true));
    let cancelled = callback(&service, &mut rt);
    // Seek resets state; track ramps settle well before the final source samples.
    assert!(
        !different(&baseline[1536..], &cancelled[1536..]),
        "cancel did not restore PCM kind={kind} base={:?} cancel={:?}",
        &baseline[1800..1810],
        &cancelled[1800..1810]
    );
    assert!(preview(&service, false));
    let command = match kind {
        0 => Command::SetTrackParam(float_core::SetTrackParam {
            track,
            value: TrackParam::Volume(Db::new(-12.0).unwrap()),
        }),
        1 => Command::SetTrackParam(float_core::SetTrackParam {
            track,
            value: TrackParam::Pan(float_core::Pan::new(1.0).unwrap()),
        }),
        _ => Command::SetEffectParam(float_core::SetEffectParam {
            instance,
            param_id: "makeup_gain_db".into(),
            value: -12.0,
        }),
    };
    service
        .apply_batch(Batch::new("commit drag", vec![command]), context())
        .unwrap();
    let committed = callback(&service, &mut rt);
    assert!(different(&baseline, &committed));
    assert_eq!(service.bus.history().len(), 1);
    assert!(
        rt.active_graph_for_test()
            .unwrap()
            .semantic_contract_for_test()
    );
    service.undo(&policy(), true).unwrap();
    let undone = callback(&service, &mut rt);
    assert!(!different(&baseline[1536..], &undone[1536..]));
    service.redo(&policy(), true).unwrap();
    let redone = callback(&service, &mut rt);
    assert!(!different(&committed[1536..], &redone[1536..]));
}

#[test]
fn ordinary_gain_preview_cancel_commit_undo_redo_pcm() {
    gesture(0);
}
#[test]
fn ordinary_pan_preview_cancel_commit_undo_redo_pcm() {
    gesture(1);
}
#[test]
fn ordinary_builtin_preview_cancel_commit_undo_redo_pcm() {
    gesture(2);
}

#[test]
fn ordinary_empty_midi_save_open_events_and_later_synth() {
    let (fixture, _) = music_flow_project(false, true, false, false, false);
    let master = fixture.tracks().last().unwrap().clone();
    let project = Project::new(
        fixture.meta().clone(),
        vec![master.clone()],
        MixerState::with_sends(Some(master.id()), vec![]),
        vec![],
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let midi = &fixture.tracks()[1];
    let track = midi.id();
    service
        .apply_batch(
            Batch::new(
                "Add MIDI",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Await instrument".into(),
                })],
            ),
            context(),
        )
        .unwrap();
    let clip = &midi.clips()[0];
    service
        .apply_batch(
            Batch::new(
                "Write notes before instrument",
                vec![Command::AddClip(float_core::AddClip {
                    track,
                    clip: clip.id,
                    placement: clip.placement,
                    extent: clip.extent,
                    content: clip.content.clone(),
                })],
            ),
            context(),
        )
        .unwrap();
    let ir = crate::semantic_graph_ir::lower_project(
        service.project(),
        &std::collections::HashMap::new(),
        crate::semantic_graph_ir::Capacity {
            max_nodes: 128,
            max_edges: 256,
            max_delay_frames: 65_536,
            sample_format: crate::semantic_graph_ir::SampleFormat::PlanarF32,
        },
    )
    .unwrap();
    use crate::semantic_graph_ir::{NodeId, PortId};
    assert!(ir.nodes.contains(&NodeId::Silence(track)));
    assert!(ir.nodes.contains(&NodeId::Source(track)));
    assert!(
        !ir.edges
            .iter()
            .any(|edge| edge.source == NodeId::Source(track)),
        "unconsumed events must not enter audio routes"
    );
    assert!(
        ir.edges
            .iter()
            .any(|edge| edge.source == NodeId::Silence(track)
                && edge.destination == NodeId::Mix(track)
                && edge.source_port == PortId::Main)
    );
    let mut rt = service.take_rt_processor().unwrap();
    assert!(callback(&service, &mut rt).iter().all(|s| *s == 0.0));
    assert!(
        service
            .project()
            .tracks()
            .iter()
            .find(|t| t.id() == track)
            .unwrap()
            .chain()
            .is_empty()
    );
    service.transport().stop();
    service
        .save_project(dir.path(), "ordinary-empty-midi")
        .unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(snapshot(service.project()), snapshot(loaded.project()));
    let mut reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        PlaybackMedia::new(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    assert!(
        reopened
            .render_current(0, 1024)
            .unwrap()
            .samples
            .iter()
            .all(|s| *s == 0.0)
    );
    let instance = midi.chain()[0].id();
    let before = snapshot(reopened.project());
    let revision = reopened.bus.revision();
    assert!(
        reopened
            .apply_batch(
                Batch::new(
                    "FX before instrument is unsupported",
                    vec![Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.eq".into(),
                        at: 0
                    })]
                ),
                context()
            )
            .is_err()
    );
    assert_eq!(reopened.bus.revision(), revision);
    assert_eq!(snapshot(reopened.project()), before);
    assert!(reopened.bus.history().is_empty());
    reopened
        .apply_batch(
            Batch::new(
                "Choose Synth",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.synth".into(),
                    at: 0,
                })],
            ),
            context(),
        )
        .unwrap();
    assert!(
        reopened
            .render_current(0, 1024)
            .unwrap()
            .samples
            .iter()
            .any(|s| s.abs() > 1e-6)
    );
    let mut reopened_rt = reopened.take_rt_processor().unwrap();
    assert!(
        callback(&reopened, &mut reopened_rt)
            .iter()
            .any(|s| s.abs() > 1e-6)
    );
    reopened.undo(&policy(), true).unwrap();
    assert!(
        callback(&reopened, &mut reopened_rt)
            .iter()
            .all(|s| *s == 0.0)
    );
    reopened.redo(&policy(), true).unwrap();
    assert!(
        callback(&reopened, &mut reopened_rt)
            .iter()
            .any(|s| s.abs() > 1e-6)
    );
}
