//! ADR-0142: external CLAP plug-ins are discovered but not hosted yet (#128).
//!
//! A catalogued external CLAP must not be insertable into a chain, because the
//! engine would compile it to a bypassed processor and the track would play as
//! passthrough. The insertion is refused with a structured error and nothing is
//! committed. A project that already contains one still loads, with a warning.

use std::collections::HashMap;

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, Command, CommandBus, CommandPolicy, EffectInstance,
    InsertEffect, InstanceId, MixerState, PluginBackendKind, PluginId, Project, ProjectId,
    ProjectMeta, ReplacePluginChain, TimeSignature, Timestamp, Track, TrackId, TrackKind,
};
use float_engine::{EngineService, EngineServiceError, GraphCompiler};
use uuid::Uuid;

const SAMPLE_RATE: u32 = 48_000;
const EXTERNAL: &str = "com.example.external-reverb";

fn track_id() -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(142_001))
}

fn project(chain: Vec<EffectInstance>) -> Project {
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(142)),
        SAMPLE_RATE,
        float_core::TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let track = Track::from_parts(
        track_id(),
        TrackKind::Audio,
        "audio",
        Vec::new(),
        chain,
        Vec::new(),
        float_core::TrackMixState::default(),
    );
    Project::new(meta, vec![track], MixerState::default(), Vec::new()).unwrap()
}

fn service() -> EngineService {
    EngineService::new(CommandBus::new(project(Vec::new())), HashMap::new(), 16).unwrap()
}

fn context(n: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(n),
        CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
    )
}

fn insert(plugin_id: &str, n: u128) -> Command {
    Command::InsertEffect(InsertEffect {
        track: track_id(),
        instance: InstanceId::from_uuid(Uuid::from_u128(142_100 + n)),
        plugin_id: plugin_id.to_owned(),
        at: 0,
    })
}

#[test]
fn inserting_an_external_clap_is_refused_and_commits_nothing() {
    let mut service = service();
    let revision = service.snapshot().revision();
    let result = service.apply_batch(
        Batch::new(
            "insert external CLAP",
            vec![insert(&format!("clap:{EXTERNAL}"), 1)],
        ),
        context(1),
    );
    match result {
        Err(EngineServiceError::ClapPluginNotHosted { plugin_id }) => {
            assert_eq!(plugin_id, EXTERNAL);
        }
        other => panic!("expected ClapPluginNotHosted, got {other:?}"),
    }
    assert!(service.project().tracks()[0].chain().is_empty());
    assert_eq!(service.snapshot().revision(), revision);
}

#[test]
fn a_dry_run_refuses_what_execution_refuses() {
    let mut service = service();
    let propose = ApplyContext::propose(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
    );
    let result = service.propose_batch(
        Batch::new(
            "dry-run external CLAP",
            vec![insert(&format!("clap:{EXTERNAL}"), 6)],
        ),
        propose.clone(),
    );
    assert!(
        matches!(result, Err(EngineServiceError::ClapPluginNotHosted { ref plugin_id }) if plugin_id == EXTERNAL),
        "{result:?}"
    );
    let ok = service.propose_batch(
        Batch::new("dry-run built-in", vec![insert("builtin:float.eq", 7)]),
        propose,
    );
    assert!(ok.is_ok(), "built-in effects stay proposable: {ok:?}");
}

#[test]
fn a_refused_clap_rolls_back_the_whole_batch() {
    let mut service = service();
    let new_track = TrackId::from_uuid(Uuid::from_u128(142_002));
    let result = service.apply_batch(
        Batch::new(
            "track plus external CLAP",
            vec![
                Command::AddTrack(AddTrack {
                    id: new_track,
                    kind: TrackKind::Audio,
                    name: "added".into(),
                }),
                insert("builtin:float.eq", 2),
                insert(&format!("clap:{EXTERNAL}"), 3),
            ],
        ),
        context(1),
    );
    assert!(matches!(
        result,
        Err(EngineServiceError::ClapPluginNotHosted { .. })
    ));
    assert_eq!(
        service.project().tracks().len(),
        1,
        "no partial application"
    );
    assert!(service.project().tracks()[0].chain().is_empty());
}

#[test]
fn replacing_a_chain_with_an_external_clap_is_refused() {
    let mut service = service();
    let result = service.apply_batch(
        Batch::new(
            "replace chain",
            vec![Command::ReplacePluginChain(ReplacePluginChain {
                track: track_id(),
                plugin_ids: vec!["builtin:float.eq".into(), format!("clap:{EXTERNAL}")],
            })],
        ),
        context(1),
    );
    assert!(matches!(
        result,
        Err(EngineServiceError::ClapPluginNotHosted { .. })
    ));
    assert!(service.project().tracks()[0].chain().is_empty());
}

#[test]
fn built_in_and_hosted_self_clap_ids_are_not_refused_by_this_rule() {
    let mut service = service();
    service
        .apply_batch(
            Batch::new("built-in", vec![insert("builtin:float.eq", 4)]),
            context(1),
        )
        .expect("built-in effects stay insertable");
    let result = service.apply_batch(
        Batch::new("self CLAP", vec![insert("clap:dev.floatdaw.self-eq", 5)]),
        context(2),
    );
    assert!(
        !matches!(result, Err(EngineServiceError::ClapPluginNotHosted { .. })),
        "the hosted self-CLAP fixture is not an unhosted external plug-in: {result:?}"
    );
}

#[test]
fn a_saved_project_that_already_holds_an_external_clap_still_loads_with_a_warning() {
    let effect = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(142_200)),
        PluginId {
            backend: PluginBackendKind::Clap,
            id: EXTERNAL.to_owned(),
        },
        "slot",
        0,
    );
    let with_clap = project(vec![effect]);
    let graph = GraphCompiler::new()
        .compile(&with_clap, &HashMap::new(), 1)
        .expect("loading must not fail because a plug-in is not hosted");
    let codes: Vec<_> = graph
        .warnings()
        .iter()
        .map(|warning| warning.code)
        .collect();
    assert_eq!(codes, ["plugin_instantiate_failed"]);
}
