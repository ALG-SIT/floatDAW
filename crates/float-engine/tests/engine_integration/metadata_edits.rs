//! View metadata must never publish an audio graph, including history moves.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};

fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
    )
    .with_confirmation(true)
}

#[test]
fn group_visibility_is_graph_free_undoable_and_persisted_in_music_profile() {
    let dir = tempfile::tempdir().unwrap();
    let track = TrackId::from_uuid(uuid::Uuid::from_u128(1));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(2));
    let project = Project::new(
        ProjectMeta::new(
            12,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::new(track, TrackKind::Audio, "Track"),
            Track::new(
                TrackId::from_uuid(uuid::Uuid::from_u128(4)),
                TrackKind::Audio,
                "Other",
            ),
            Track::new(
                TrackId::from_uuid(uuid::Uuid::from_u128(3)),
                TrackKind::Master,
                "Master",
            ),
        ],
        MixerState::new(Some(TrackId::from_uuid(uuid::Uuid::from_u128(3)))),
        vec![],
    )
    .unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        dir.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "group",
                vec![Command::CreateTrackGroup(CreateTrackGroup {
                    bus,
                    name: "Group".into(),
                    members: vec![track, TrackId::from_uuid(uuid::Uuid::from_u128(4))],
                })],
            ),
            context(),
        )
        .unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    let transport = service.transport();
    assert!(transport.play());
    rt.process(&mut [0.0; 128]);
    let generation = service.activation_status().published_generation;
    for collapsed in [true, false] {
        service
            .apply_batch(
                Batch::new(
                    "visibility",
                    vec![Command::SetTrackGroupCollapsed(SetTrackGroupCollapsed {
                        bus,
                        collapsed,
                    })],
                ),
                context(),
            )
            .unwrap();
        assert_eq!(
            service.activation_status().published_generation,
            generation,
            "view edit rebuilt graph"
        );
        assert_eq!(service.project().track_groups()[0].collapsed, collapsed);
        let policy = context().policy().clone();
        service.undo(&policy, true).unwrap();
        assert_eq!(service.project().track_groups()[0].collapsed, !collapsed);
        assert_eq!(
            service.activation_status().published_generation,
            generation,
            "view undo rebuilt graph"
        );
        service.redo(&policy, true).unwrap();
        assert_eq!(service.project().track_groups()[0].collapsed, collapsed);
        assert_eq!(
            service.activation_status().published_generation,
            generation,
            "view redo rebuilt graph"
        );
        let before = transport.position();
        rt.process(&mut [0.0; 128]);
        assert_eq!(transport.position(), before + 64);
        assert!(!transport.plugin_state_capture_active());
    }
    let marker_id = MarkerId::from_uuid(uuid::Uuid::from_u128(20));
    for command in [
        Command::RenameTrack(RenameTrack {
            track,
            name: "Renamed".into(),
        }),
        Command::AddMarker(AddMarker {
            marker_id,
            name: "Verse".into(),
            position: ClipPlacement::Absolute {
                start: SampleTime::new(64).unwrap(),
            },
        }),
        Command::MoveMarker(MoveMarker {
            marker_id,
            position: ClipPlacement::Absolute {
                start: SampleTime::new(128).unwrap(),
            },
        }),
        Command::RenameMarker(RenameMarker {
            marker_id,
            name: "Chorus".into(),
        }),
        Command::DeleteMarker(DeleteMarker { marker_id }),
    ] {
        service
            .apply_batch(Batch::new("annotation", vec![command]), context())
            .unwrap();
        assert_eq!(service.activation_status().published_generation, generation);
        let policy = context().policy().clone();
        service.undo(&policy, true).unwrap();
        service.redo(&policy, true).unwrap();
        assert_eq!(service.activation_status().published_generation, generation);
    }
    transport.stop();
    service.save_project(dir.path(), "metadata-test").unwrap();
    assert_eq!(
        float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap()
            .project()
            .track_groups(),
        service.project().track_groups()
    );
    assert!(transport.play());
    drop(rt);
    service.shutdown().unwrap();
}
