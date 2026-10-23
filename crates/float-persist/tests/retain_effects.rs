//! Partial chain edits retain all fields and immutable blob/media references on disk.
use float_core::*;
use uuid::Uuid;
#[path = "../../float-core/tests/support/retain_fixture.rs"]
mod support;

#[test]
fn frontend_removal_and_replacement_roundtrip_survivors_history_and_blobs() {
    for key in ["deletion", "replacement"] {
        let dir = tempfile::tempdir().unwrap();
        let blobs = [
            b"vendor-state-synth".as_slice(),
            b"vendor-state-eq-one".as_slice(),
            b"vendor-state-eq-two".as_slice(),
        ];
        let states: Vec<_> = blobs
            .iter()
            .map(|bytes| float_persist::store_plugin_state(dir.path(), bytes).unwrap())
            .collect();
        let base = support::fixture();
        let original = &base.tracks()[0];
        let effects = original
            .chain()
            .iter()
            .zip(&states)
            .map(|(effect, state)| {
                let mut value = serde_json::to_value(effect).unwrap();
                value["state_ref"] = serde_json::to_value(state).unwrap();
                serde_json::from_value::<EffectInstance>(value).unwrap()
            })
            .collect();
        let source = Track::from_parts(
            original.id(),
            original.kind(),
            original.name(),
            original.clips().to_vec(),
            effects,
            original.automation().to_vec(),
            TrackMixState::default(),
        );
        let before = Project::new(
            ProjectMeta::new(
                float_persist::SCHEMA_VERSION,
                ProjectId::from_uuid(Uuid::from_u128(100)),
                48000,
                TempoMap::constant(48000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![source, base.tracks()[1].clone()],
            base.mixer().clone(),
            base.pool().to_vec(),
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("media/proxy")).unwrap();
        std::fs::write(
            dir.path().join("media/proxy/fixture.wav"),
            b"immutable-media",
        )
        .unwrap();
        let frontend: serde_json::Value = serde_json::from_str(include_str!(
            "../../float-core/tests/fixtures/retain_frontend_commands.json"
        ))
        .unwrap();
        let batch: Batch = serde_json::from_value(frontend[key].clone()).unwrap();
        let mut bus = CommandBus::new(before.clone());
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        bus.apply_batch(
            batch,
            ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone())
                .with_confirmation(true),
        )
        .unwrap();
        let after = bus.project().clone();
        let removed =
            InstanceId::from_uuid(Uuid::from_u128(if key == "deletion" { 11 } else { 10 }));
        let survivors: Vec<_> = before.tracks()[0]
            .chain()
            .iter()
            .filter(|e| e.id() != removed)
            .cloned()
            .collect();
        let actual: Vec<_> = after.tracks()[0]
            .chain()
            .iter()
            .filter(|e| {
                key != "replacement" || e.id() != InstanceId::from_uuid(Uuid::from_u128(20))
            })
            .cloned()
            .collect();
        assert_eq!(actual, survivors);
        for expected in [&after, &before, &after] {
            float_persist::save_project(dir.path(), bus.project(), bus.revision(), "retain-test")
                .unwrap();
            let loaded = float_persist::load_project(dir.path())
                .into_loaded()
                .unwrap();
            assert_eq!(loaded.project(), expected);
            for (state, bytes) in states.iter().zip(&blobs) {
                assert_eq!(
                    float_persist::load_plugin_state(dir.path(), state).unwrap(),
                    *bytes
                );
            }
            assert_eq!(
                std::fs::read(dir.path().join("media/proxy/fixture.wav")).unwrap(),
                b"immutable-media"
            );
            if bus.project() == &after {
                bus.undo(&policy, true).unwrap();
            } else {
                bus.redo(&policy, true).unwrap();
            }
        }
        let encoded = serde_json::to_vec(bus.history()[0].forward_commands()).unwrap();
        let commands: Vec<Command> = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(commands, bus.history()[0].forward_commands());
        assert_eq!(commands[0].kind(), CommandKind::RemoveEffect);
    }
}
