use super::*;
use float_core::{BeatTick, EffectInstance, MidiClipContent, Note, PluginBackendKind, PluginId};

fn midi_project(project: Project) -> Project {
    let ticks = BeatTick::new(float_core::TICKS_PER_QUARTER / 3).unwrap();
    let midi = Track::from_parts(
        TrackId::from_uuid(uid(WET)),
        TrackKind::Midi,
        "Synth",
        vec![
            Clip::new(
                ClipId::from_uuid(uid(0xce02)),
                ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                ClipExtent::Musical {
                    len: BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
                },
                ClipContent::Midi(MidiClipContent {
                    notes: vec![Note {
                        channel: 0,
                        start: BeatTick::ZERO,
                        len: ticks,
                        key: 60,
                        velocity: 110,
                    }],
                    events: vec![],
                    local_start: BeatTick::ZERO,
                    local_len: BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap(),
        ],
        vec![EffectInstance::new(
            InstanceId::from_uuid(uid(0xce03)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "Synth",
            0,
        )],
        vec![],
        TrackMixState::default(),
    );
    Project::new(
        project.meta().clone(),
        vec![project.tracks()[0].clone(), midi],
        project.mixer().clone(),
        vec![],
    )
    .unwrap()
}

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_post_instrument_fx_retains_held_note_and_note_off() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("37");
    let reference = mapped_service(vec![0.0; 16384], midi_project);
    let expected = reference.render_current(0, 16384).unwrap().samples;
    assert!(expected.iter().any(|s| s.abs() > 1e-5));
    let mut service = mapped_service(vec![0.0; 16384], midi_project);
    service
        .apply_batch(
            Batch::new(
                "post synth FX",
                vec![
                    Command::InsertEffect(InsertEffect {
                        track: TrackId::from_uuid(uid(WET)),
                        instance: InstanceId::from_uuid(uid(FIXTURE_INSTANCE)),
                        plugin_id: bundle.plugin_id(),
                        at: 1,
                    }),
                    gain(0.5),
                ],
            ),
            context(1),
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for block in 0..112 {
        if block == 24 {
            service
                .apply_batch(
                    Batch::new("held note bypass", vec![enable(false)]),
                    context(2),
                )
                .unwrap();
        }
        if block == 72 {
            service
                .apply_batch(
                    Batch::new("after note off resume", vec![enable(true)]),
                    context(3),
                )
                .unwrap();
        }
        let position = service.transport().position() as usize;
        let mut output = [0.0; BLOCK as usize * 2];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        // Reference is the built-in instrument alone, not the foreign renderer.
        if (12..24).contains(&block) || (36..72).contains(&block) || block >= 84 {
            let scale = if !(24..72).contains(&block) { 0.5 } else { 1.0 };
            for (offset, frame) in output.chunks_exact(2).enumerate() {
                let content = position + offset - 37 - BLOCK as usize;
                for channel in 0..2 {
                    assert!(
                        (frame[channel] - expected[content * 2 + channel] * scale).abs() < 1e-5,
                        "block={block} content={content}, {frame:?}"
                    );
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
