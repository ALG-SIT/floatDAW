//! Apple DLSMusicDevice MIDI-offset oracle for parameter-split renders.
//! Requires macOS system Audio Units.
#[cfg(target_os = "macos")]
#[test]
fn apple_dls_note_onset_is_unchanged_by_parameter_split() {
    use float_au::{AuDescriptor, AuOutputBus, AuProcessor};
    const FRAMES: usize = 128;
    const NOTE_AT: u32 = 96;
    const PARAMETER_AT: u32 = 37;
    let descriptor = AuDescriptor::from_stable_id("aumu:dls :appl").unwrap();
    let mut control = AuProcessor::instantiate(&descriptor, 48000.0, FRAMES as u32).unwrap();
    let mut automated = AuProcessor::instantiate(&descriptor, 48000.0, FRAMES as u32).unwrap();
    // Re-assert an existing value at frame 37: it is audibly a no-op but
    // forces the native render to split at that frame.
    let parameter = automated
        .parameters()
        .iter()
        .find(|p| automated.parameter(p.id).is_ok())
        .expect("DLSMusicDevice exposes a readable global parameter")
        .id;
    let value = automated.parameter(parameter).unwrap();
    let render = |processor: &mut AuProcessor, automate: bool| {
        let layout = processor.audio_bus_descriptor();
        let mut buffers: Vec<(u32, Vec<f32>, Vec<f32>)> = layout
            .outputs
            .iter()
            .map(|bus| (bus.channels, vec![0.0_f32; FRAMES], vec![0.0_f32; FRAMES]))
            .collect();
        if automate {
            processor
                .set_parameter(parameter, value, PARAMETER_AT)
                .unwrap();
        }
        processor.send_midi_event(0x90, 60, 127, NOTE_AT).unwrap();
        let mut outputs: Vec<AuOutputBus<'_>> = buffers
            .iter_mut()
            .map(|(channels, left, right)| AuOutputBus {
                channels: *channels,
                left,
                right: if *channels == 2 { right } else { &mut [] },
            })
            .collect();
        processor.process_buses(&[], &mut outputs).unwrap();
        drop(outputs);
        buffers.swap_remove(0).1
    };
    let onset = |samples: &[f32]| samples.iter().position(|s| s.abs() > 1e-6);
    let expected = render(&mut control, false);
    let actual = render(&mut automated, true);
    let expected_onset = onset(&expected);
    eprintln!(
        "control onset {expected_onset:?}, automated onset {:?}",
        onset(&actual)
    );
    assert!(
        expected_onset.is_some_and(|frame| frame >= NOTE_AT as usize),
        "control DLS note must start at or after its MIDI offset"
    );
    assert_eq!(onset(&actual), expected_onset, "split moved the note onset");
    for (frame, (a, e)) in actual.iter().zip(&expected).enumerate() {
        assert!((a - e).abs() < 1e-6, "frame {frame}: {a} != {e}");
    }
}
