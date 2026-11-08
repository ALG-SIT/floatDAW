use super::*;

#[test]
#[ignore = "requires protocol child; not vendor qualification"]
fn music_vst3_first_adopted_bypass_uses_warmed_dry_history() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("257");
    let mut service = service(vec![0.25; 16384]);
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle), gain(0.5)]),
            context(1),
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for _ in 0..16 {
        rt.process(&mut [0.0; BLOCK as usize * 2]);
        std::thread::sleep(Duration::from_millis(20));
    }
    service
        .apply_batch(Batch::new("bypass", vec![enable(false)]), context(2))
        .unwrap();
    let mut adopted = 0;
    for _ in 0..8 {
        let before = service.transport().position();
        let mut output = [0.0; BLOCK as usize * 2];
        rt.process(&mut output);
        let status = service.activation_status();
        if status.callback_active_generation == Some(status.published_generation)
            && service.transport().position() > before
        {
            adopted += 1;
            for frame in output.chunks_exact(2) {
                assert!((frame[0] - 0.25).abs() < 1e-6);
                assert!(
                    frame[1] >= 0.125 - 1e-6 && frame[1] <= 0.25 + 1e-6,
                    "cold dry history at adoption: {frame:?}"
                );
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(adopted >= 4);
    service
        .apply_batch(Batch::new("resume", vec![enable(true)]), context(3))
        .unwrap();
    let mut rendered = 0usize;
    for _ in 0..10 {
        let before = service.transport().position();
        let mut output = [0.0; BLOCK as usize * 2];
        rt.process(&mut output);
        let status = service.activation_status();
        if status.callback_active_generation == Some(status.published_generation)
            && service.transport().position() > before
        {
            for (offset, frame) in output.chunks_exact(2).enumerate() {
                // Graph adoption uses the established 15 ms linear de-click.
                let mix = ((rendered + offset) as f32 / (SAMPLE_RATE / 1000 * 15) as f32).min(1.0);
                let expected = 0.25 + (0.125 - 0.25) * mix;
                assert!(
                    (frame[1] - expected).abs() < 1e-6,
                    "resume reused/missed wet receipt frame={} actual={} expected={expected}",
                    rendered + offset,
                    frame[1]
                );
            }
            rendered += BLOCK as usize;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(rendered >= 1024);
}
