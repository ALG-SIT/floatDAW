use super::*;
use float_core::{EffectInstance, PluginBackendKind, PluginId, SendRoute};

const MASTER: u128 = 0x4113_0005;
const BUS: u128 = 0x4113_0006;

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_audio_bus_master_fader_pdc_meter() {
    let _host = use_fixture_host();
    for target in [WET, BUS, MASTER] {
        let bundle = FixtureBundle::new("37");
        let mut service = mapped_service(vec![0.25; 8192], |project| {
            let mut tracks = project.tracks().to_vec();
            tracks.push(Track::new(
                TrackId::from_uuid(uid(BUS)),
                TrackKind::Bus,
                "Bus",
            ));
            let target_id = TrackId::from_uuid(uid(target));
            let mut effect = EffectInstance::new(
                InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
                PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: bundle.0.display().to_string(),
                },
                "protocol effect",
                37,
            );
            effect.set_param("gain".into(), 0.5);
            // Default EQ is unity, but is a real post-foreign built-in stage.
            let eq = EffectInstance::new(
                InstanceId::from_uuid(uid(0x4113_0007)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.eq".into(),
                },
                "post EQ",
                0,
            );
            tracks = tracks
                .into_iter()
                .map(|track| {
                    let mut mix = TrackMixState::default();
                    if track.id() == TrackId::from_uuid(uid(DRY)) {
                        mix.pan = Pan::new(-1.0).unwrap();
                    }
                    if track.id() == TrackId::from_uuid(uid(WET)) {
                        mix.pan = Pan::new(1.0).unwrap();
                        mix.mute = target == BUS;
                    }
                    let chain = if track.id() == target_id {
                        mix.volume = Db::new(-6.0).unwrap();
                        vec![effect.clone(), eq.clone()]
                    } else {
                        vec![]
                    };
                    Track::from_parts(
                        track.id(),
                        track.kind(),
                        track.name(),
                        track.clips().to_vec(),
                        chain,
                        vec![],
                        mix,
                    )
                })
                .collect();
            let sends = if target == BUS {
                vec![SendRoute {
                    source: TrackId::from_uuid(uid(WET)),
                    destination: TrackId::from_uuid(uid(BUS)),
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: true,
                    source_output: None,
                    destination_input: None,
                }]
            } else {
                vec![]
            };
            Project::new(
                project.meta().clone(),
                tracks,
                MixerState::with_sends(Some(TrackId::from_uuid(uid(MASTER))), sends),
                project.pool().to_vec(),
            )
            .unwrap()
        });
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        for enabled in [true, false, true] {
            if !enabled
                || !service
                    .project()
                    .track(TrackId::from_uuid(uid(target)))
                    .unwrap()
                    .chain()[0]
                    .enabled()
            {
                service
                    .apply_batch(Batch::new("toggle", vec![enable(enabled)]), context(2))
                    .unwrap();
            }
            for block in 0..16 {
                let mut output = [0.0; BLOCK as usize * 2];
                let _ = service.instance_meters(InstanceId::from_uuid(uid(0x4113_0007)));
                assert_no_alloc::reset_violation_count();
                assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
                assert_eq!(assert_no_alloc::violation_count(), 0);
                if block >= 12 {
                    let fader = 10.0f32.powf(-6.0 / 20.0);
                    let wet = 0.25 * fader * if enabled { 0.5 } else { 1.0 };
                    // A pre-fader send taps before pan, so the Bus receives both
                    // source channels while the muted direct path contributes none.
                    let left = if target == MASTER {
                        wet
                    } else if target == BUS {
                        0.25 + wet
                    } else {
                        0.25
                    };
                    let meter = service
                        .instance_meters(InstanceId::from_uuid(uid(0x4113_0007)))
                        .unwrap();
                    assert!(meter.processed_frames > 0);
                    let expected_peak =
                        20.0f32 * (0.25f32 * if enabled { 0.5 } else { 1.0 }).log10();
                    assert!(
                        (meter.output_peak_db - expected_peak).abs() < 1e-4,
                        "post-FX meter {meter:?}"
                    );
                    for frame in output.chunks_exact(2) {
                        assert!(
                            (frame[0] - left).abs() < 1e-5,
                            "target {target:x}: {frame:?} left {left}"
                        );
                        assert!(
                            (frame[1] - wet).abs() < 1e-5,
                            "target {target:x}: {frame:?} wet {wet}"
                        );
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
