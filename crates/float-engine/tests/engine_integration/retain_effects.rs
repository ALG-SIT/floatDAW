//! Structural edits run through the real Service graph compilation/commit path.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};
use uuid::Uuid;
#[path = "../../../float-core/tests/support/retain_fixture.rs"]
mod support;

#[test]
fn frontend_partial_removals_keep_surviving_effects_through_service_rebuild() {
    let frontend: serde_json::Value = serde_json::from_str(include_str!(
        "../../../float-core/tests/fixtures/retain_frontend_commands.json"
    ))
    .unwrap();
    for key in ["deletion", "replacement"] {
        let before = support::fixture();
        let removed =
            InstanceId::from_uuid(Uuid::from_u128(if key == "deletion" { 11 } else { 10 }));
        let mut service =
            EngineService::new(CommandBus::new(before.clone()), PlaybackMedia::new(), 64).unwrap();
        let batch: Batch = serde_json::from_value(frontend[key].clone()).unwrap();
        service
            .apply_batch(
                batch,
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(1),
                    CommandPolicy::for_level(
                        PermissionLevel::ExecuteDestructiveRequiresConfirm,
                        64,
                    ),
                )
                .with_confirmation(true),
            )
            .unwrap();
        let survivors: Vec<_> = before.tracks()[0]
            .chain()
            .iter()
            .filter(|e| e.id() != removed)
            .cloned()
            .collect();
        let actual: Vec<_> = service.project().tracks()[0]
            .chain()
            .iter()
            .filter(|e| {
                key != "replacement" || e.id() != InstanceId::from_uuid(Uuid::from_u128(20))
            })
            .cloned()
            .collect();
        assert_eq!(actual, survivors);
        for (old, new) in before.tracks()[0]
            .automation()
            .iter()
            .zip(service.project().tracks()[0].automation())
        {
            if matches!(old.target(),AutomationTarget::Plugin{instance_id,..} if *instance_id==removed)
            {
                assert_eq!(new.state(), &AutomationLaneState::OrphanedMissingTarget);
            } else {
                assert_eq!(old, new);
            }
        }
    }
}
