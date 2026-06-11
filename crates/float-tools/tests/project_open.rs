//! Standalone project create/load decision tests.

use std::sync::Arc;

use float_tools::{ProjectOpenDecision, open_project_service};
use tempfile::tempdir;

#[test]
fn standalone_project_is_created_then_loaded_via_current_manifest() {
    let temp = tempdir().unwrap();
    let project = temp.path().join("open.floatproj");

    let (service, rt, decision) = open_project_service(&project, "test").unwrap();
    assert_eq!(decision, ProjectOpenDecision::Created);
    drop(rt);
    Arc::try_unwrap(service).ok().unwrap().shutdown().unwrap();

    let (service, rt, decision) = open_project_service(&project, "test").unwrap();
    assert_eq!(decision, ProjectOpenDecision::LoadedCurrent);
    drop(rt);
    Arc::try_unwrap(service).ok().unwrap().shutdown().unwrap();
}
