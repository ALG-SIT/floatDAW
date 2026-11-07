//! Native Apple lowpass offset oracle; requires macOS system Audio Units.
#[cfg(target_os = "macos")]
#[test]
fn apple_lowpass_parameter_offset_does_not_mutate_earlier_pcm() {
    use float_au::{AuDescriptor, AuInputBus, AuOutputBus, AuProcessor};
    let descriptor = AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap();
    let mut control = AuProcessor::instantiate(&descriptor, 48000.0, 128).unwrap();
    let mut automated = AuProcessor::instantiate(&descriptor, 48000.0, 128).unwrap();
    let cutoff = control.parameters().iter().find(|p| p.id == 0).unwrap();
    eprintln!("cutoff catalog: {cutoff:?}");
    assert_eq!(cutoff.min, 10.0);
    control.set_parameter(0, 16000.0, 0).unwrap();
    automated.set_parameter(0, 16000.0, 0).unwrap();
    automated.set_parameter(0, 100.0, 37).unwrap();
    let input: Vec<f32> = (0..128)
        .map(|i| (i as f32 * std::f32::consts::TAU * 3000.0 / 48000.0).sin() * 0.25)
        .collect();
    let mut cl = vec![0.0; 128];
    let mut cr = cl.clone();
    let mut al = cl.clone();
    let mut ar = cl.clone();
    let inputs = [AuInputBus {
        channels: 2,
        left: Some(&input),
        right: Some(&input),
    }];
    control
        .process_buses(
            &inputs,
            &mut [AuOutputBus {
                channels: 2,
                left: &mut cl,
                right: &mut cr,
            }],
        )
        .unwrap();
    automated
        .process_buses(
            &inputs,
            &mut [AuOutputBus {
                channels: 2,
                left: &mut al,
                right: &mut ar,
            }],
        )
        .unwrap();
    for frame in 0..37 {
        assert!(
            (al[frame] - cl[frame]).abs() < 1e-7,
            "early mutation at {frame}: {} != {}",
            al[frame],
            cl[frame]
        );
    }
    eprintln!(
        "tail {:?} {:?}, parameter {}",
        &al[37..45],
        &cl[37..45],
        automated.parameter(0).unwrap()
    );
    assert!(
        al[37..]
            .iter()
            .zip(&cl[37..])
            .any(|(a, b)| (a - b).abs() > 1e-5)
    );
}
