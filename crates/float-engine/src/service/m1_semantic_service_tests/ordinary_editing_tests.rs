use super::*;

pub(super) fn policy() -> CommandPolicy {
    CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64)
}

pub(super) fn context() -> ApplyContext {
    service_user_context(
        1,
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
    )
    .with_confirmation(true)
}

pub(super) fn music_service(automated: bool) -> (EngineService, tempfile::TempDir) {
    let (project, media) = music_flow_project(true, false, true, true, automated);
    let dir = tempfile::tempdir().unwrap();
    let service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    (service, dir)
}

#[test]
fn ordinary_gain_preview_is_reachable() {
    let (service, _dir) = music_service(false);
    assert!(service.preview_track_param(
        service.project().tracks()[0].id(),
        &TrackParam::Volume(Db::new(-6.0).unwrap())
    ));
}

#[test]
fn ordinary_pan_preview_is_reachable() {
    let (service, _dir) = music_service(false);
    assert!(service.preview_track_param(
        service.project().tracks()[0].id(),
        &TrackParam::Pan(float_core::Pan::new(0.75).unwrap())
    ));
}

#[test]
fn ordinary_builtin_preview_is_reachable() {
    let (service, _dir) = music_service(false);
    assert!(service.preview_effect_parameter(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04)),
        "low_gain_db",
        -12.0
    ));
}

#[test]
fn ordinary_fader_touch_is_reachable() {
    let (mut service, _dir) = music_service(true);
    let track = service.project().tracks()[0].id();
    assert!(
        service
            .preview_automation_value(AutomationTarget::TrackFader { track }, -6.0, false)
            .unwrap()
    );
}

#[test]
fn ordinary_empty_midi_add_is_a_silent_committed_track() {
    let (project, media) = music_flow_project(false, false, false, false, false);
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project.clone()),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let id = TrackId::from_uuid(uuid::Uuid::from_u128(0xef01));
    service
        .apply_batch(
            Batch::new(
                "Add MIDI before choosing instrument",
                vec![Command::AddTrack(float_core::AddTrack {
                    id,
                    kind: TrackKind::Midi,
                    name: "Intentional silence".into(),
                })],
            ),
            context(),
        )
        .expect("ordinary AddTrack(Midi) must commit before inserting an instrument");
    let track = service
        .project()
        .tracks()
        .iter()
        .find(|t| t.id() == id)
        .unwrap();
    assert_eq!(track.kind(), TrackKind::Midi);
    assert!(track.chain().is_empty());
    assert_eq!(service.project().mixer(), project.mixer());
    assert_eq!(
        service.project().meta().schema_version(),
        project.meta().schema_version()
    );
    assert_eq!(service.bus.history().len(), 1);
    assert!(
        service
            .render_current(0, 1024)
            .unwrap()
            .samples
            .iter()
            .all(|v| *v == 0.0)
    );
}
