//! Transport changes between a graph publication and its first callback.
//!
//! The test thread is the only callback driver, so call order alone fixes the
//! interleaving. `FLOAT_TEST_TRANSPORT_PLUGIN` runs the same assertions with
//! another zero-latency gain-1 plug-in (AU protocol child, installed VST3).
use super::*;
use float_core::SetLoopRegion;
use float_engine::RtProcessor;

const FRAMES: usize = BLOCK as usize;
/// Source samples before the split are positive, later ones negative.
const SPLIT: usize = 16_384;
const TARGET: u64 = 20_480;

fn id() -> InstanceId {
    InstanceId::from_uuid(uid(FIXTURE_INSTANCE))
}

fn plugin() -> String {
    std::env::var("FLOAT_TEST_TRANSPORT_PLUGIN")
        .unwrap_or_else(|_| "vst3:dev.floatdaw.sandbox-gain-test".into())
}

fn sample(position: usize) -> f32 {
    let value = ((position * 37) % 4093 + 1) as f32 / 16_384.0;
    if position < SPLIT { value } else { -value }
}

fn insert(track: u128, instance: u128, plugin: &str) -> Command {
    Command::InsertEffect(InsertEffect {
        track: TrackId::from_uuid(uid(track)),
        instance: InstanceId::from_uuid(uid(instance)),
        plugin_id: plugin.into(),
        at: 0,
    })
}

fn loop_region(end_sample: u64) -> Command {
    Command::SetLoopRegion(SetLoopRegion {
        enabled: true,
        start_sample: 0,
        end_sample,
    })
}

fn apply(service: &mut EngineService, commands: Vec<Command>) {
    service
        .apply_batch(Batch::new("edit", commands), context(1))
        .unwrap();
}

/// One callback; the child then finishes the request before the next step.
fn callback(rt: &mut RtProcessor) -> Vec<f32> {
    callback_frames(rt, FRAMES)
}

fn callback_frames(rt: &mut RtProcessor, frames: usize) -> Vec<f32> {
    let mut block = vec![0.0; frames * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut block));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    // A native child drops the block that starts its reset, so it never reports
    // that one complete; the default child finishes every block.
    let native = std::env::var_os("FLOAT_TEST_TRANSPORT_PLUGIN").is_some();
    let limit = Duration::from_millis(if native { 100 } else { 5000 });
    let start = std::time::Instant::now();
    while rt.sandbox_submission_completed_for_test(id()) == Some(false) {
        if start.elapsed() >= limit {
            assert!(native, "child did not finish");
            break;
        }
        std::thread::yield_now();
    }
    block
}

fn stopped() -> (EngineService, RtProcessor) {
    let mut service = service((0..65_536).map(sample).collect());
    service.set_plugin_block_frames(FRAMES).unwrap();
    apply(&mut service, vec![insert(WET, FIXTURE_INSTANCE, &plugin())]);
    let rt = service.take_rt_processor().unwrap();
    (service, rt)
}

fn playing() -> (EngineService, RtProcessor) {
    let (service, mut rt) = stopped();
    assert!(service.transport().play());
    for _ in 0..16 {
        callback(&mut rt);
    }
    (service, rt)
}

/// The published graph must be active after `callbacks`, with a moving
/// transport and both tracks at the PDC position. Returns every sample rendered.
fn assert_adopted(
    name: &str,
    service: &EngineService,
    rt: &mut RtProcessor,
    callbacks: u64,
) -> Vec<f32> {
    let deferred = service.activation_status().deferred_callbacks;
    let start = service.transport().position();
    let mut rendered = Vec::new();
    for _ in 0..callbacks {
        rendered.extend(callback(rt));
    }
    let status = service.activation_status();
    let position = service.transport().position();
    let mut adopted_after = (status.callback_active_generation
        == Some(status.published_generation))
    .then_some(callbacks);
    for n in callbacks..32 {
        rendered.extend(callback(rt));
        let now = service.activation_status();
        if adopted_after.is_none()
            && now.callback_active_generation == Some(now.published_generation)
        {
            adopted_after = Some(n + 1);
        }
    }
    eprintln!(
        "{name}: adopted_after={adopted_after:?} {status:?} position={start}->{position} peak={}",
        rendered.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()))
    );
    assert_eq!(adopted_after, Some(callbacks), "{name}");
    assert_eq!(status.deferred_reason, None, "{name}");
    assert_eq!(status.deferred_callbacks, deferred, "{name}");
    assert_eq!(position, start + callbacks * FRAMES as u64, "{name}");
    let at = service.transport().position() as usize;
    let block = callback(rt);
    for (offset, frame) in block.chunks_exact(2).enumerate() {
        let expected = sample(at + offset - FRAMES);
        for (channel, value) in frame.iter().enumerate() {
            assert!(
                (value - expected).abs() < 1e-4,
                "{name} channel={channel} position={at} offset={offset} {value} != {expected}"
            );
        }
    }
    rendered
}

/// `true` when any sample came from before the split.
fn plays_old_position(rendered: &[f32]) -> bool {
    rendered.iter().any(|x| *x > 1e-6)
}

fn seek_after_edit(name: &str, edit: impl FnOnce(&mut EngineService)) {
    let (mut service, mut rt) = playing();
    edit(&mut service);
    assert!(service.transport().seek(TARGET));
    let rendered = assert_adopted(name, &service, &mut rt, 1);
    assert!(!plays_old_position(&rendered), "{name}: old position audio");
}

#[test]
fn seek_after_new_stream_edit() {
    seek_after_edit("insert_before+seek", |s| {
        apply(s, vec![insert(WET, 777, "builtin:float.eq")]);
    });
}

#[test]
fn seek_after_retained_stream_edit() {
    seek_after_edit("other_track+seek", |s| {
        apply(s, vec![insert(DRY, 777, "builtin:float.eq")]);
    });
}

/// After a callback shorter than the block, the FIFO still holds old audio.
#[test]
fn seek_after_short_callback_and_retained_stream_edit() {
    let (mut service, mut rt) = playing();
    callback_frames(&mut rt, FRAMES / 2);
    apply(&mut service, vec![insert(DRY, 777, "builtin:float.eq")]);
    assert!(service.transport().seek(TARGET));
    let rendered = assert_adopted("short+other_track+seek", &service, &mut rt, 1);
    assert!(!plays_old_position(&rendered));
}

#[test]
fn seek_after_two_pending_edits() {
    seek_after_edit("two_edits+seek", |s| {
        apply(s, vec![insert(DRY, 777, "builtin:float.eq")]);
        apply(s, vec![insert(WET, 778, "builtin:float.eq")]);
    });
}

#[test]
fn seek_after_undo() {
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    seek_after_edit("undo+seek", |s| {
        apply(s, vec![insert(WET, 777, "builtin:float.eq")]);
        s.undo(&policy, false).unwrap();
    });
}

#[test]
fn seek_between_two_pending_edits() {
    let (mut service, mut rt) = playing();
    apply(&mut service, vec![insert(DRY, 777, "builtin:float.eq")]);
    assert!(service.transport().seek(TARGET));
    apply(&mut service, vec![insert(WET, 778, "builtin:float.eq")]);
    let rendered = assert_adopted("edit+seek+edit", &service, &mut rt, 1);
    assert!(!plays_old_position(&rendered));
}

#[test]
fn stop_and_play_after_edit() {
    for (name, track) in [("insert_before", WET), ("other_track", DRY)] {
        let (mut service, mut rt) = playing();
        apply(&mut service, vec![insert(track, 777, "builtin:float.eq")]);
        service.transport().stop();
        assert!(service.transport().play());
        assert_adopted(&format!("{name}+stop+play"), &service, &mut rt, 1);
        // The adopted graph keeps following ordinary transport changes.
        assert!(service.transport().seek(TARGET));
        assert_adopted(&format!("{name}+next seek"), &service, &mut rt, 1);
    }
}

#[test]
fn play_after_stopped_edit() {
    for (name, track) in [("insert_before", WET), ("other_track", DRY)] {
        let (mut service, mut rt) = stopped();
        for _ in 0..4 {
            callback(&mut rt);
        }
        apply(&mut service, vec![insert(track, 777, "builtin:float.eq")]);
        assert!(service.transport().play());
        assert_adopted(&format!("stopped {name}+play"), &service, &mut rt, 1);
    }
}

#[test]
fn edit_and_play_before_the_first_callback() {
    let (mut service, mut rt) = stopped();
    apply(&mut service, vec![insert(DRY, 777, "builtin:float.eq")]);
    assert!(service.transport().play());
    assert_adopted("first callback", &service, &mut rt, 1);
}

#[test]
fn loop_change_with_or_after_edit() {
    for (name, together) in [("edit&loop", true), ("edit+loop", false)] {
        let (mut service, mut rt) = playing();
        let edit = insert(WET, 777, "builtin:float.eq");
        if together {
            apply(&mut service, vec![edit, loop_region(60_000)]);
        } else {
            apply(&mut service, vec![edit]);
            apply(&mut service, vec![loop_region(60_000)]);
        }
        assert_adopted(name, &service, &mut rt, 1);
        assert!(service.transport().loop_enabled());
    }
}

/// Control: the same operations with the adopting callback in between.
#[test]
fn one_callback_between_edit_and_transport_change() {
    for name in ["seek", "stop+play"] {
        let (mut service, mut rt) = playing();
        apply(&mut service, vec![insert(WET, 777, "builtin:float.eq")]);
        callback(&mut rt);
        if name == "seek" {
            assert!(service.transport().seek(TARGET));
        } else {
            service.transport().stop();
            assert!(service.transport().play());
        }
        assert_adopted(&format!("control {name}"), &service, &mut rt, 1);
    }
}

/// A parameter edit reaches the child although a seek follows at once.
/// The level check needs a plug-in whose parameter 0 is its gain, as in the fixtures.
#[test]
fn seek_after_parameter_edit() {
    let blocks = [false, true].map(|adopt_first| {
        let (mut service, mut rt) = playing();
        apply(
            &mut service,
            vec![Command::SetEffectParam(SetEffectParam {
                instance: id(),
                param_id: "vst3:0".into(),
                value: 0.5,
            })],
        );
        if adopt_first {
            callback(&mut rt);
        }
        assert!(service.transport().seek(TARGET));
        for _ in 0..4 {
            callback(&mut rt);
        }
        let status = service.activation_status();
        assert_eq!(
            status.callback_active_generation,
            Some(status.published_generation)
        );
        let block = callback(&mut rt);
        eprintln!("adopt_first={adopt_first} {:?} {:?}", &block[..4], status);
        block
    });
    assert_eq!(blocks[0], blocks[1]);
    // Left is the dry track, right the edited one.
    assert!((blocks[0][1] - blocks[0][0] * 0.5).abs() < 1e-4);
}
