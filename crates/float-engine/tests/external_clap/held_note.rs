use super::*;

fn instrument(rig: &Rig, stateful: bool) -> EngineService {
    if stateful {
        std::fs::write(rig.dir.path().join("preset"), []).unwrap();
    }
    std::fs::write(rig.dir.path().join("count-voices"), []).unwrap();
    let project = midi_project_with_length(audio(signal()).0, float_core::TICKS_PER_QUARTER);
    let mut s = rig.service((project, PlaybackMedia::new()), 128);
    apply(&mut s, vec![wet("clap:test.synth")]);
    s
}

// Include the asynchronous pipeline and de-click ramp, then require steady PCM.
fn check(rt: &mut RtProcessor, expected: f32) {
    let peaks: Vec<_> = (0..16).map(|_| peak(&process(rt, 128))).collect();
    assert_eq!(peak(&peaks), expected, "{peaks:?}");
    assert_eq!(&peaks[12..], &[expected; 4]);
}

#[test]
fn seek_chases_once_then_releases_at_note_end() {
    let rig = Rig::new();
    let mut s = instrument(&rig, false);
    let mut rt = start(&mut s);
    check(&mut rt, 0.5);
    assert!(s.transport().seek(6000));
    check(&mut rt, 0.5);
    assert!(s.transport().seek(4000));
    process(&mut rt, 128);
    // At 120 BPM the quarter note ends at sample 24000.
    assert!(s.transport().seek(21952));
    check(&mut rt, 0.5);
    for _ in 0..4 {
        process(&mut rt, 128);
    }
    check(&mut rt, 0.);
}

#[test]
fn seek_clears_release_tail_and_immediate_stop_does_not_stick() {
    let rig = Rig::new();
    let mut s = instrument(&rig, true);
    let mut rt = start(&mut s);
    check(&mut rt, 0.5);
    assert!(s.transport().seek(25000));
    check(&mut rt, 0.);
    assert!(s.transport().seek(5000));
    check(&mut rt, 0.5);
    assert!(s.transport().seek(8000));
    process(&mut rt, 128);
    s.transport().stop();
    check(&mut rt, 0.);
}

#[test]
fn redo_insert_while_playing_chases_once_after_stop() {
    let policy = CommandPolicy::for_level(
        float_core::PermissionLevel::ExecuteDestructiveRequiresConfirm,
        16,
    );
    for stateful in [false, true] {
        let rig = Rig::new();
        let mut s = instrument(&rig, stateful);
        let mut rt = start(&mut s);
        check(&mut rt, 0.5);
        s.transport().stop();
        check(&mut rt, 0.);
        s.undo(&policy, !stateful).unwrap();
        check(&mut rt, 0.);
        s.transport().play();
        check(&mut rt, 0.);
        s.redo(&policy, false).unwrap();
        assert_eq!(
            s.project().tracks()[1].chain()[0].state_ref().is_some(),
            stateful
        );
        check(&mut rt, 0.5);
    }
}
