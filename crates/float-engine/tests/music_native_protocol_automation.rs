//! Owned protocol oracle: fixed native domain, offsets and reported-latency isolation.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};
use float_media::MediaBuffer;
use std::sync::Arc;

use uuid::Uuid;
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
#[ignore = "requires owned vst3_latency_fixture_child"]
fn music_owned_protocol_native_offsets_and_reported_latency_isolation() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("native-automation-fixture.vst3");
    std::fs::create_dir(&bundle).unwrap();
    std::fs::write(bundle.join("float-vst3-latency-fixture.txt"), "32").unwrap();
    assert!(
        std::env::var("FLOAT_PLUGIN_HOST")
            .unwrap()
            .contains("vst3_latency_fixture_child")
    );
    let track = TrackId::from_uuid(Uuid::from_u128(0xab01));
    let master = TrackId::from_uuid(Uuid::from_u128(0xab02));
    let instance = InstanceId::from_uuid(Uuid::from_u128(0xab03));
    let media = MediaId::from_uuid(Uuid::from_u128(0xab04));
    let mut fx = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: bundle.to_string_lossy().into_owned(),
        },
        "AGain",
        0,
    );
    fx.set_param("gain".into(), 0.25);
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xab05)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(8192).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, 8192, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(0xab06)),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                track,
                TrackKind::Audio,
                "Audio",
                vec![clip],
                vec![fx],
                vec![],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(master)),
        vec![MediaAsset::new(
            media,
            None,
            "media/proxy/sdk.wav",
            "sdk-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..8192).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
    let buffers = PlaybackMedia::from([(
        media,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 1, 48000).unwrap(),
    )]);
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        buffers,
        16,
        directory.path(),
        vec![],
    )
    .unwrap();
    let health = service.snapshot().plugin_health().to_vec();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].raw_latency, 32);
    assert_eq!(
        health[0].health,
        float_plugin_sandbox::PluginHealth::Available
    );
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32);
    let context = || {
        ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone())
            .with_confirmation(true)
    };
    let target = format!("{}:vst3:0", instance.as_uuid());
    service
        .apply_batch(
            Batch::new(
                "protocol lane",
                [(0, 0.25), (37, 0.75), (149, 0.5)]
                    .into_iter()
                    .map(|(at, value)| {
                        Command::AddAutomationPoint(AddAutomationPoint {
                            target: target.clone(),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::new(at).unwrap(),
                            },
                            value,
                            curve: Some(CurveShape::Hold),
                        })
                    })
                    .collect(),
            ),
            context(),
        )
        .unwrap();
    let output = service.render_current(0, 1024).unwrap();
    assert!(output.samples[..320].iter().all(|s| *s == 0.0));
    for frame in 160..1024 {
        let content = frame - 160;
        let gain = if content < 37 {
            0.25
        } else if content < 149 {
            0.75
        } else {
            0.5
        };
        for ch in 0..2 {
            assert!(
                (output.samples[frame * 2 + ch] - source[content] * gain).abs() < 1e-6,
                "owned offset {frame}"
            );
        }
    }
    for (id, value) in [(1, 0.5), (2, 0.5), (999, 0.5), (0, 1.1)] {
        let before = service.project().clone();
        assert!(
            service
                .apply_batch(
                    Batch::new(
                        "atomic capability refusal",
                        vec![
                            Command::RenameTrack(RenameTrack {
                                track,
                                name: "must not commit".into()
                            }),
                            Command::AddAutomationPoint(AddAutomationPoint {
                                target: format!("{}:vst3:{id}", instance.as_uuid()),
                                at: ClipPlacement::Absolute {
                                    start: SampleTime::ZERO
                                },
                                value,
                                curve: Some(CurveShape::Hold)
                            }),
                        ]
                    ),
                    context()
                )
                .is_err()
        );
        assert_eq!(service.project(), &before);
    }
    service
        .apply_batch(
            Batch::new(
                "controlled reported latency fault",
                vec![Command::AddAutomationPoint(AddAutomationPoint {
                    target: format!("{}:vst3:7", instance.as_uuid()),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    value: 0.9,
                    curve: Some(CurveShape::Hold),
                })],
            ),
            context(),
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0; 256];
    for block in 0..16 {
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        if block > 10 {
            assert!(
                output.iter().all(|s| *s == 0.0),
                "reported latency change must isolate, not retime PDC"
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(service.snapshot().plugin_health()[0].raw_latency, 64);
    drop(rt);
    service.shutdown().unwrap();
}
