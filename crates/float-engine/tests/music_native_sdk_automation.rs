//! Explicit SDK gate: AGain built from Steinberg SDK, not the protocol fixture.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};
use float_media::MediaBuffer;
use std::sync::Arc;

use uuid::Uuid;
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
#[ignore = "requires SDK float-plugin-host/scanner and FLOAT_VST3_AGAIN_BUNDLE"]
fn music_sdk_again_native_lane_pcm_touch_history() {
    let bundle = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").expect("AGain bundle required"),
    );
    let host = std::path::PathBuf::from(
        std::env::var_os("FLOAT_PLUGIN_HOST").expect("SDK helper required"),
    );
    assert_eq!(host.file_stem().unwrap(), "float-plugin-host");
    assert!(host.is_file());
    assert!(bundle.join("Contents/MacOS/again").is_file());
    let directory = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    assert!(float_plugin::use_vst3_cache_dir(cache.path().to_path_buf()));
    let descriptors = float_plugin::Vst3Backend.scan_in(&[bundle], cache.path());
    let effect = descriptors
        .iter()
        .find(|d| d.capability == float_plugin::PluginCapability::Effect && d.name == "AGain VST3")
        .expect("real AGain class");
    let track = TrackId::from_uuid(Uuid::from_u128(0xab01));
    let master = TrackId::from_uuid(Uuid::from_u128(0xab02));
    let instance = InstanceId::from_uuid(Uuid::from_u128(0xab03));
    let media = MediaId::from_uuid(Uuid::from_u128(0xab04));
    let mut fx = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: effect.plugin_id.id.clone(),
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
        buffers.clone(),
        16,
        directory.path(),
        vec![],
    )
    .unwrap();
    let health = service.snapshot().plugin_health().to_vec();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].raw_latency, 0);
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
    let commands = [(0, 0.25), (37, 0.75), (149, 0.5)]
        .into_iter()
        .map(|(sample, value)| {
            Command::AddAutomationPoint(AddAutomationPoint {
                target: target.clone(),
                at: ClipPlacement::Musical {
                    start: TempoMap::constant(48000, 120.0)
                        .unwrap()
                        .sample_to_beat(SampleTime::new(sample).unwrap()),
                },
                value,
                curve: Some(CurveShape::Hold),
            })
        })
        .collect();
    service
        .apply_batch(Batch::new("SDK native lane", commands), context())
        .expect("real automatable normalized AGain parameter");
    let baseline = service.render_current(0, 1024).unwrap();
    assert!(baseline.samples[..256].iter().all(|v| *v == 0.0));
    for frame in 128..1024 {
        let content = frame - 128;
        let gain = if content < 37 {
            0.25
        } else if content < 149 {
            0.75
        } else {
            0.5
        };
        for ch in 0..2 {
            assert!(
                (baseline.samples[frame * 2 + ch] - source[content] * gain).abs() < 1e-6,
                "frame {frame} ch {ch}: {} != {}",
                baseline.samples[frame * 2 + ch],
                source[content] * gain
            );
        }
    }
    let automation_target = service.project().tracks()[0].automation()[0]
        .target()
        .clone();
    let snapshot = service.project().clone();
    let mut rt = service.take_rt_processor().unwrap();
    let render = |service: &EngineService, rt: &mut float_engine::RtProcessor| {
        service.transport().play();
        let mut output = vec![0.0; 4096];
        for block in output.chunks_mut(256) {
            assert_no_alloc::assert_no_alloc(|| rt.process(block));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        output
    };
    assert!(
        service
            .preview_automation_value(automation_target.clone(), 0.9, false)
            .unwrap()
    );
    let touched = render(&service, &mut rt);
    for frame in 384..1024 {
        assert!((touched[frame * 2] - source[frame - 128] * 0.9).abs() < 1e-6);
    }
    assert!(
        service
            .preview_automation_value(automation_target.clone(), 0.9, true)
            .unwrap()
    );
    service.transport().seek(0);
    let ended = render(&service, &mut rt);
    eprintln!(
        "ended positions {:?}, sources {:?}, health {:?}",
        [ended[768], ended[770], ended[1024], ended[1536]],
        [source[256], source[257], source[384], source[640]],
        service.snapshot().plugin_health()
    );
    for frame in 384..1024 {
        assert!(
            (ended[frame * 2] - source[frame - 128] * 0.5).abs() < 1e-6,
            "TouchEnd frame {frame}: {} != {}",
            ended[frame * 2],
            source[frame - 128] * 0.5
        );
    }
    assert_eq!(service.project(), &snapshot);
    for bad in [-0.1, 1.1] {
        assert!(
            !service
                .preview_automation_value(automation_target.clone(), bad, false)
                .unwrap()
        );
    }
    let metadata = service
        .snapshot()
        .plugin_parameters()
        .get(&instance)
        .unwrap()
        .clone();
    eprintln!("actual SDK catalog {metadata:?}");
    for bad_id in ["vst3:4294967295".to_owned()].into_iter().chain(
        metadata
            .iter()
            .filter(|p| p.read_only || !p.automatable)
            .map(|p| format!("vst3:{}", p.id)),
    ) {
        let before = service.project().clone();
        assert!(
            service
                .apply_batch(
                    Batch::new(
                        "atomic unsupported native",
                        vec![
                            Command::RenameTrack(RenameTrack {
                                track,
                                name: "must not commit".into()
                            }),
                            Command::AddAutomationPoint(AddAutomationPoint {
                                target: format!("{}:{bad_id}", instance.as_uuid()),
                                at: ClipPlacement::Absolute {
                                    start: SampleTime::ZERO
                                },
                                value: 0.5,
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
    let expected = service.project().tracks()[0].automation()[0].points()[2];
    service
        .apply_batch(
            Batch::new(
                "Musical native point update",
                vec![Command::UpdateAutomationPoint(UpdateAutomationPoint {
                    target: target.clone(),
                    point_index: 2,
                    expected,
                    at: expected.at,
                    value: 0.6,
                })],
            ),
            context(),
        )
        .unwrap();
    let edited_start = service.transport().position() as usize;
    let edited = render(&service, &mut rt);
    for frame in 1024..2048 {
        assert!(
            (edited[frame * 2] - source[edited_start + frame - 128] * 0.6).abs() < 1e-6,
            "edited frame {frame} actual {} expected {} status {:?}",
            edited[frame * 2],
            source[edited_start + frame - 128] * 0.6,
            service.activation_status()
        );
    }
    service.undo(&policy, true).unwrap();
    let undone_start = service.transport().position() as usize;
    let undone = render(&service, &mut rt);
    for frame in 1024..2048 {
        assert!((undone[frame * 2] - source[undone_start + frame - 128] * 0.5).abs() < 1e-6);
    }
    service.redo(&policy, true).unwrap();
    let redone_start = service.transport().position() as usize;
    let redone = render(&service, &mut rt);
    for frame in 1024..2048 {
        assert!((redone[frame * 2] - source[redone_start + frame - 128] * 0.6).abs() < 1e-6);
    }
    service.transport().stop();
    let mut silence = [0.0; 256];
    for _ in 0..8 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut silence));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(rt);
    let saved = service
        .save_project(directory.path(), "native-automation")
        .unwrap();
    eprintln!(
        "SDK save result {saved:?}; health {:?}",
        service.snapshot().plugin_health()
    );
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(!saved.plugin_state_capture_deferred);
    service.shutdown().unwrap();
    let loaded = float_persist::load_project(directory.path())
        .into_loaded()
        .unwrap();
    let reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        buffers,
        16,
        directory.path(),
        vec![],
    )
    .unwrap();
    let replay = reopened.render_current(0, 1024).unwrap();
    for frame in 384..1024 {
        assert!((replay.samples[frame * 2] - source[frame - 128] * 0.6).abs() < 1e-6);
    }
    reopened.shutdown().unwrap();
}
