use float_core::*;
use uuid::Uuid;
fn track_id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
pub fn fixture() -> Project {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/retain_frontend_commands.json")).unwrap();
    let mut effect_data = data["track"]["effects"].clone();
    for effect in effect_data.as_array_mut().unwrap() {
        effect["media_slots"] = serde_json::json!([
            MediaId::from_uuid(Uuid::from_u128(50)),
            null,
            MediaId::from_uuid(Uuid::from_u128(50))
        ]);
    }
    let effects: Vec<EffectInstance> = serde_json::from_value(effect_data).unwrap();
    let mut lanes: Vec<AutomationLane> = effects
        .iter()
        .enumerate()
        .map(|(i, e)| {
            AutomationLane::new(
                AutomationLaneId::from_uuid(Uuid::from_u128(30 + i as u128)),
                AutomationTarget::Plugin {
                    instance_id: e.id(),
                    stable_slot_id: e.stable_slot_id().into(),
                    plugin_id: e.plugin_id().clone(),
                    param_id: e.params().keys().next().unwrap().clone(),
                },
                AutomationTimebase::Musical,
            )
        })
        .chain([AutomationLane::new(
            AutomationLaneId::from_uuid(Uuid::from_u128(40)),
            AutomationTarget::TrackPan { track: track_id(1) },
            AutomationTimebase::Musical,
        )])
        .collect();
    for (i, lane) in lanes.iter_mut().enumerate() {
        let mut value = serde_json::to_value(&*lane).unwrap();
        value["points"] = serde_json::to_value([AutomationPoint {
            at: ClipPlacement::Musical {
                start: BeatTick::new(960).unwrap(),
            },
            value: 0.25,
            curve: CurveShape::Bezier { tension: 0.3 },
        }])
        .unwrap();
        if i == 2 {
            value["state"] = serde_json::json!({"state":"suspended_by_user"});
        }
        *lane = serde_json::from_value(value).unwrap();
    }
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(100)),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                track_id(1),
                TrackKind::Midi,
                "Retained FX",
                vec![],
                effects,
                lanes,
                TrackMixState::default(),
            ),
            Track::new(track_id(2), TrackKind::Bus, "Bus"),
        ],
        MixerState::new(None),
        vec![MediaAsset::new(
            MediaId::from_uuid(Uuid::from_u128(50)),
            None,
            "media/proxy/fixture.wav",
            "media-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap()
}
