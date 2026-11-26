//! Actual frontend batches use the ordinary apply_batch façade.
use float_core::*;
use float_desktop::{BackendStatusView, DesktopFacade};
use float_engine::{EngineService, EngineServiceThread, PlaybackMedia};
use float_tools::ToolApi;
use std::sync::{Arc, Mutex};
use uuid::Uuid;
#[path = "../../../../crates/float-core/tests/support/retain_fixture.rs"]
mod support;

#[test]
fn frontend_removal_applies_at_revision_and_preserves_survivors_in_desktop() {
    let data: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../crates/float-core/tests/fixtures/retain_frontend_commands.json"
    ))
    .unwrap();
    for key in ["deletion", "replacement"] {
        let dir = tempfile::tempdir().unwrap();
        let before = support::fixture();
        let engine =
            EngineService::new(CommandBus::new(before.clone()), PlaybackMedia::new(), 64).unwrap();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        drop(rt);
        let service = Arc::new(service);
        let api = Arc::new(ToolApi::new(
            service.clone(),
            "retain-desktop",
            PermissionLevel::ExecuteSafe,
            None,
        ));
        let facade = DesktopFacade::new(
            service.clone(),
            api,
            dir.path().into(),
            "retain-test",
            None,
            Some(0),
            Arc::new(Mutex::new(BackendStatusView::default())),
        );
        let batch: Batch = serde_json::from_value(data[key].clone()).unwrap();
        let error = facade
            .apply_batch_with_metadata(batch.clone(), ActionSource::Ui, None, Some(99))
            .unwrap_err();
        assert!(error.to_string().contains("revision"), "{error:?}");
        assert_eq!(service.snapshot().unwrap().project(), &before);
        facade
            .apply_batch_with_metadata(batch, ActionSource::Ui, None, Some(0))
            .unwrap();
        let after = service.snapshot().unwrap().project().clone();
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
        facade.undo(false).unwrap();
        assert_eq!(service.snapshot().unwrap().project(), &before);
        facade.redo(false).unwrap();
        assert_eq!(service.snapshot().unwrap().project(), &after);
        service.shutdown_shared().unwrap();
    }
}
